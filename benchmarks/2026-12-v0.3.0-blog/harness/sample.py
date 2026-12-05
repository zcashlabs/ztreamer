#!/usr/bin/env python3
"""Resource and progress sampler for one benchmark run.

Every --interval seconds it writes one CSV row per watched process (aggregating any child
processes in its process tree, such as zinder's supervised role subprocesses): CPU seconds (user
and system), RSS, peak RSS, threads, and disk bytes read and written (from /proc/PID/io). It also
writes the indexed height, read from the Prometheus endpoint of ztreamerd or zingod, the /readyz
endpoint of zinder, or the log of lightwalletd, and every 15 s the disk use of the --du
directories.

Watched processes are given as NAME=PIDFILE. A PID file can appear later; the sampler waits.
The sampler stops when --stop-file exists.
"""
import argparse, csv, json, os, re, subprocess, sys, time, urllib.error, urllib.request

CLK = os.sysconf("SC_CLK_TCK")
PAGE = os.sysconf("SC_PAGE_SIZE")


def read_pid(path):
    try:
        return int(open(path).read().strip())
    except (OSError, ValueError):
        return None


def pid_tree(root_pid):
    """Returns [root_pid] plus all live descendant PIDs, or [] if root_pid is gone."""
    if not os.path.exists(f"/proc/{root_pid}"):
        return []
    children = {}
    try:
        entries = os.listdir("/proc")
    except OSError:
        return [root_pid]
    for name in entries:
        if not name.isdigit():
            continue
        p = int(name)
        try:
            stat = open(f"/proc/{p}/stat").read()
            ppid = int(stat[stat.rindex(")") + 2 :].split()[1])
            children.setdefault(ppid, []).append(p)
        except (OSError, ValueError):
            continue
    out, stack = [], [root_pid]
    seen = set()
    while stack:
        cur = stack.pop()
        if cur in seen:
            continue
        seen.add(cur)
        out.append(cur)
        stack.extend(children.get(cur, ()))
    return out


def single_proc_stats(pid):
    try:
        stat = open(f"/proc/{pid}/stat").read()
        fields = stat[stat.rindex(")") + 2 :].split()
        # fields[11]=utime, [12]=stime, [13]=cutime (reaped children), [14]=cstime (reaped children)
        utime = (int(fields[11]) + int(fields[13])) / CLK
        stime = (int(fields[12]) + int(fields[14])) / CLK
        threads = int(fields[17])
        status = open(f"/proc/{pid}/status").read()
        rss = int(re.search(r"VmRSS:\s+(\d+)", status).group(1)) * 1024
        hwm = int(re.search(r"VmHWM:\s+(\d+)", status).group(1)) * 1024
        anon = int(re.search(r"RssAnon:\s+(\d+)", status).group(1)) * 1024
        file_ = int(re.search(r"RssFile:\s+(\d+)", status).group(1)) * 1024
        io = dict(l.split(": ") for l in open(f"/proc/{pid}/io").read().splitlines())
        return dict(
            cpu_user_s=utime,
            cpu_sys_s=stime,
            rss_bytes=rss,
            rss_peak_bytes=hwm,
            rss_anon_bytes=anon,
            rss_file_bytes=file_,
            threads=threads,
            read_bytes=int(io["read_bytes"]),
            write_bytes=int(io["write_bytes"]),
        )
    except (OSError, AttributeError, ValueError, KeyError):
        return None


def proc_stats(pid):
    pids = pid_tree(pid)
    if not pids:
        return None
    totals = None
    for p in pids:
        s = single_proc_stats(p)
        if not s:
            continue
        if totals is None:
            totals = dict(s)
        else:
            for k, v in s.items():
                totals[k] += v
    return totals


def ztreamer_height(url):
    try:
        text = urllib.request.urlopen(url, timeout=2).read().decode()
    except OSError:
        return ""
    m = re.search(r"^ztreamer_index_durable_block_height(?:\{[^}]*\})?\s+(\S+)", text, re.M)
    return m.group(1) if m and m.group(1) != "NaN" else ""


def zingod_height(url):
    """The lowest finalized height of the zingod indexes: every index has the block."""
    try:
        text = urllib.request.urlopen(url, timeout=2).read().decode()
    except OSError:
        return ""
    heights = [float(v) for v in re.findall(r"^zingod_index_finalized_height\{[^}]*\}\s+(\S+)$", text, re.M)]
    return str(int(min(heights))) if heights else ""


def zinder_height(url):
    """Reads current_height from zinder's /readyz JSON (returned on both HTTP 200 and 503)."""
    try:
        text = urllib.request.urlopen(url, timeout=2).read().decode()
    except urllib.error.HTTPError as e:
        try:
            text = e.read().decode()
        except OSError:
            return ""
    except OSError:
        return ""
    try:
        data = json.loads(text)
    except ValueError:
        return ""
    h = data.get("current_height")
    return str(int(h)) if h is not None else ""


def trees_height(index_dir):
    """The height that the note commitment trees of a ztreamerd index reach (zt-trees.py)."""
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import importlib
    return importlib.import_module("zt-trees").trees_through(index_dir)


class LwdLog:
    """Reads the newest height from the lightwalletd log, incrementally."""

    PAT = re.compile(r"Adding block to cache (\d+)|Waiting for block: (\d+)")

    def __init__(self, path):
        self.path, self.pos, self.height = path, 0, ""

    def __call__(self):
        try:
            with open(self.path, errors="replace") as f:
                f.seek(self.pos)
                for line in f:
                    m = self.PAT.search(line)
                    if m:
                        self.height = m.group(1) or str(int(m.group(2)) - 1)
                self.pos = f.tell()
        except OSError:
            pass
        return self.height


def du(path):
    try:
        out = subprocess.run(["du", "-sb", path], capture_output=True, text=True, timeout=60)
        return out.stdout.split()[0] if out.returncode == 0 else ""
    except (subprocess.TimeoutExpired, IndexError):
        return ""


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--out", required=True)
    p.add_argument("--proc", action="append", default=[], help="NAME=PIDFILE")
    p.add_argument("--ztreamer-metrics", help="http://host:port/metrics")
    p.add_argument("--lwd-log")
    p.add_argument("--zingod-metrics", help="http://host:port/metrics of the zingod admin listener")
    p.add_argument("--zinder-readyz", help="http://host:port/readyz of the zinder ops listener")
    p.add_argument("--zt-index", help="ztreamerd index directory: sample the trees height every 5 s")
    p.add_argument("--du", action="append", default=[], help="NAME=DIR")
    p.add_argument("--interval", type=float, default=1.0)
    p.add_argument("--stop-file", required=True)
    a = p.parse_args()
    procs = [x.split("=", 1) for x in a.proc]
    dus = [x.split("=", 1) for x in a.du]
    lwd = LwdLog(a.lwd_log) if a.lwd_log else None
    cols = ["unix_s", "process", "pid", "cpu_user_s", "cpu_sys_s", "rss_bytes", "rss_peak_bytes",
            "rss_anon_bytes", "rss_file_bytes", "threads", "read_bytes", "write_bytes", "indexed_height", "trees_height"]
    du_out = open(a.out.replace(".csv", "-disk.csv"), "w", newline="")
    du_w = csv.writer(du_out)
    du_w.writerow(["unix_s", "name", "bytes"])
    last_du = last_trees = 0.0
    trees = ""
    with open(a.out, "w", newline="") as f:
        w = csv.DictWriter(f, cols)
        w.writeheader()
        while not os.path.exists(a.stop_file):
            now = time.time()
            if a.ztreamer_metrics:
                height = ztreamer_height(a.ztreamer_metrics)
            elif a.zingod_metrics:
                height = zingod_height(a.zingod_metrics)
            elif a.zinder_readyz:
                height = zinder_height(a.zinder_readyz)
            else:
                height = lwd() if lwd else ""
            if a.zt_index and now - last_trees >= 5:
                last_trees, trees = now, trees_height(a.zt_index)
            for name, pidfile in procs:
                pid = read_pid(pidfile)
                s = proc_stats(pid) if pid else None
                if s:
                    w.writerow(dict(unix_s=f"{now:.3f}", process=name, pid=pid, indexed_height=height,
                                    trees_height=trees, **s))
            f.flush()
            if dus and now - last_du >= 15:
                last_du = now
                for name, d in dus:
                    du_w.writerow([f"{now:.3f}", name, du(d)])
                du_out.flush()
            time.sleep(max(0.0, a.interval - (time.time() - now)))
    du_out.close()


if __name__ == "__main__":
    sys.exit(main())
