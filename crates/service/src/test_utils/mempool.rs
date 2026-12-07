//! Controllable, counting fake mempool [`StateBackend`] for tests.

use std::{
    collections::HashSet,
    ops::RangeInclusive,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use sapling_crypto::Node as SaplingNode;
use tokio::sync::{Notify, oneshot};
use zakura_chain::{
    amount::{Amount, NonNegative},
    block, ironwood, orchard,
    parameters::Network,
    subtree::NoteCommitmentSubtreeIndex,
    transaction::{self, Transaction, UnminedTx},
};
use ztreamer_backend::{
    AddressUtxo, BackendError, BlockHandle, MinedTransaction, StandardFee, StateBackend,
    Submission, Subtrees, TransparentAddress, TreeState,
};

use super::EmptyChain;

/// A [`StateBackend`] with a mutable mempool that counts every `mempool_transactions` call and can
/// stall one call until released. Every other method delegates to [`EmptyChain`].
#[derive(Clone, Debug, Default)]
pub struct CountingMempool {
    inner: Arc<CountingMempoolInner>,
}

impl CountingMempool {
    /// Creates a backend whose mempool initially holds `transactions`.
    pub fn new(transactions: Vec<UnminedTx>) -> Self {
        Self {
            inner: Arc::new(CountingMempoolInner {
                calls: AtomicUsize::new(0),
                state: Mutex::new(MempoolState { reply: Ok(transactions), stall: None }),
            }),
        }
    }

    /// Replaces the transactions returned by subsequent `mempool_transactions` calls.
    pub fn set(&self, transactions: Vec<UnminedTx>) {
        self.lock_state().reply = Ok(transactions);
    }

    /// Makes subsequent `mempool_transactions` calls fail with [`BackendError::Unavailable`].
    pub fn fail(&self, message: impl Into<String>) {
        self.lock_state().reply = Err(message.into());
    }

    /// Number of `mempool_transactions` calls started so far.
    pub fn calls(&self) -> usize {
        self.inner.calls.load(Ordering::SeqCst)
    }

    /// Stalls the next `mempool_transactions` call until the returned [`StallGate`] is released.
    pub fn stall_next(&self) -> StallGate {
        let entered = Arc::new(Notify::new());
        let (release, wait_release) = oneshot::channel();
        self.lock_state().stall =
            Some(PendingStall { entered: Arc::clone(&entered), release: wait_release });
        StallGate { entered, release }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, MempoolState> {
        self.inner.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Handle returned by [`CountingMempool::stall_next`] to observe and release a stalled backend
/// mempool read.
#[derive(Debug)]
pub struct StallGate {
    entered: Arc<Notify>,
    release: oneshot::Sender<()>,
}

impl StallGate {
    /// Waits until the stalled `mempool_transactions` call has started.
    pub async fn wait_entered(&self) {
        self.entered.notified().await;
    }

    /// Lets the stalled `mempool_transactions` call finish.
    pub fn release(self) {
        let _ = self.release.send(());
    }
}

#[derive(Debug, Default)]
struct CountingMempoolInner {
    calls: AtomicUsize,
    state: Mutex<MempoolState>,
}

#[derive(Debug)]
struct MempoolState {
    reply: Result<Vec<UnminedTx>, String>,
    stall: Option<PendingStall>,
}

impl Default for MempoolState {
    fn default() -> Self {
        Self { reply: Ok(Vec::new()), stall: None }
    }
}

#[derive(Debug)]
struct PendingStall {
    entered: Arc<Notify>,
    release: oneshot::Receiver<()>,
}

#[tonic::async_trait]
impl StateBackend for CountingMempool {
    fn network(&self) -> Network {
        EmptyChain.network()
    }

    async fn tip_height(&self) -> Result<Option<block::Height>, BackendError> {
        EmptyChain.tip_height().await
    }

    async fn block(&self, hash: block::Hash) -> Result<Option<BlockHandle>, BackendError> {
        EmptyChain.block(hash).await
    }

    async fn block_at_height(
        &self,
        height: block::Height,
    ) -> Result<Option<BlockHandle>, BackendError> {
        EmptyChain.block_at_height(height).await
    }

    async fn transaction(
        &self,
        hash: transaction::Hash,
    ) -> Result<Option<MinedTransaction>, BackendError> {
        EmptyChain.transaction(hash).await
    }

    async fn tree_state(&self, hash: block::Hash) -> Result<TreeState, BackendError> {
        EmptyChain.tree_state(hash).await
    }

    async fn sapling_subtrees(
        &self,
        start: NoteCommitmentSubtreeIndex,
        limit: Option<NoteCommitmentSubtreeIndex>,
    ) -> Result<Subtrees<SaplingNode>, BackendError> {
        EmptyChain.sapling_subtrees(start, limit).await
    }

    async fn orchard_subtrees(
        &self,
        start: NoteCommitmentSubtreeIndex,
        limit: Option<NoteCommitmentSubtreeIndex>,
    ) -> Result<Subtrees<orchard::tree::Node>, BackendError> {
        EmptyChain.orchard_subtrees(start, limit).await
    }

    async fn ironwood_subtrees(
        &self,
        start: NoteCommitmentSubtreeIndex,
        limit: Option<NoteCommitmentSubtreeIndex>,
    ) -> Result<Subtrees<ironwood::tree::Node>, BackendError> {
        EmptyChain.ironwood_subtrees(start, limit).await
    }

    async fn address_transaction_ids(
        &self,
        address: TransparentAddress,
        heights: RangeInclusive<block::Height>,
    ) -> Result<Vec<transaction::Hash>, BackendError> {
        EmptyChain.address_transaction_ids(address, heights).await
    }

    async fn address_balance(
        &self,
        addresses: HashSet<TransparentAddress>,
    ) -> Result<Amount<NonNegative>, BackendError> {
        EmptyChain.address_balance(addresses).await
    }

    async fn address_utxos(
        &self,
        addresses: HashSet<TransparentAddress>,
    ) -> Result<Vec<AddressUtxo>, BackendError> {
        EmptyChain.address_utxos(addresses).await
    }

    async fn mempool_transactions(&self) -> Result<Vec<UnminedTx>, BackendError> {
        self.inner.calls.fetch_add(1, Ordering::SeqCst);
        let stall = self.lock_state().stall.take();
        if let Some(stall) = stall {
            stall.entered.notify_one();
            let _ = stall.release.await;
        }
        match &self.lock_state().reply {
            Ok(transactions) => Ok(transactions.clone()),
            Err(message) => Err(BackendError::Unavailable(message.clone())),
        }
    }

    async fn submit_transaction(
        &self,
        transaction: Transaction,
    ) -> Result<Submission, BackendError> {
        EmptyChain.submit_transaction(transaction).await
    }

    async fn standard_fee(&self) -> Result<StandardFee, BackendError> {
        EmptyChain.standard_fee().await
    }
}
