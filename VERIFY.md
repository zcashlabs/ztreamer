# Verifying ztreamer Release Binaries

Official Linux release archives (`ztreamerd-<tag>-x86_64-unknown-linux-musl.tar.gz` and `ztreamerd-<tag>-aarch64-unknown-linux-musl.tar.gz`) are statically linked musl binaries built on GitHub Actions by [`.github/workflows/release.yml`](.github/workflows/release.yml).

Each release publishes:

- `ztreamerd-<TAG>-x86_64-unknown-linux-musl.tar.gz`
- `ztreamerd-<TAG>-aarch64-unknown-linux-musl.tar.gz`
- `SHA256SUMS`
- `SHA256SUMS.sig` and `SHA256SUMS.pem` (keyless Sigstore/Cosign detached signature + Fulcio certificate)
- `SHA256SUMS.sigstore.json` (keyless Sigstore v0.3 verification bundle)
- GitHub SLSA Build Provenance attestations (`actions/attest-build-provenance`) for every archive

## Signing Identity

Every release signature and attestation is minted via GitHub Actions OIDC with:

- **OIDC issuer**: `https://token.actions.githubusercontent.com`
- **Certificate identity (exact tag `<TAG>`)**:
  `https://github.com/zcashlabs/ztreamer/.github/workflows/release.yml@refs/tags/<TAG>`
- **Certificate identity regexp (any release tag)**:
  `^https://github\.com/zcashlabs/ztreamer/\.github/workflows/release\.yml@refs/tags/v.*$`
- **SLSA signer workflow**:
  `zcashlabs/ztreamer/.github/workflows/release.yml`

## 1. Verify SLSA Build Provenance (`gh attestation verify`)

Requires the [GitHub CLI (`gh`)](https://cli.github.com/) v2.49.0+.

```bash
TAG=v0.5.0
ARCH=x86_64-unknown-linux-musl # or aarch64-unknown-linux-musl
ARCHIVE="ztreamerd-${TAG}-${ARCH}.tar.gz"

gh attestation verify "${ARCHIVE}" \
  --repo zcashlabs/ztreamer \
  --signer-workflow zcashlabs/ztreamer/.github/workflows/release.yml \
  --cert-oidc-issuer https://token.actions.githubusercontent.com
```

This checks the SLSA provenance predicate, verifies the Sigstore transparency log inclusion proof, and confirms the artifact digest was produced by `zcashlabs/ztreamer/.github/workflows/release.yml`.

## 2. Verify Keyless Cosign Signature on `SHA256SUMS` (`cosign verify-blob`)

Requires [Cosign](https://docs.sigstore.dev/cosign/system_config/installation/).

### Using `SHA256SUMS.sig` and `SHA256SUMS.pem`

```bash
TAG=v0.5.0

cosign verify-blob SHA256SUMS \
  --certificate SHA256SUMS.pem \
  --signature SHA256SUMS.sig \
  --certificate-identity "https://github.com/zcashlabs/ztreamer/.github/workflows/release.yml@refs/tags/${TAG}" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

### Using the Sigstore bundle (`SHA256SUMS.sigstore.json`, Cosign v3+)

```bash
TAG=v0.5.0

cosign verify-blob SHA256SUMS \
  --bundle SHA256SUMS.sigstore.json \
  --certificate-identity "https://github.com/zcashlabs/ztreamer/.github/workflows/release.yml@refs/tags/${TAG}" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

To verify against any `v*` release tag instead of pinning `${TAG}`:

```bash
cosign verify-blob SHA256SUMS \
  --certificate SHA256SUMS.pem \
  --signature SHA256SUMS.sig \
  --certificate-identity-regexp '^https://github\.com/zcashlabs/ztreamer/\.github/workflows/release\.yml@refs/tags/v.*$' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

## 3. Check Archive Checksum and Static Linking

After `cosign verify-blob` succeeds, verify the archive against `SHA256SUMS`:

```bash
sha256sum --ignore-missing -c SHA256SUMS
tar -xzf "${ARCHIVE}"
file ./ztreamerd
```

`file ./ztreamerd` should report a statically linked ELF binary with no dynamic library dependencies.
