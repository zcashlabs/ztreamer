//! A verbose `getrawtransaction` answer.

use zakura_chain::{
    block,
    transaction::{self, Transaction},
};
use zakura_rpc::client::{GetRawTransactionResponse, TransactionObject};
use ztreamer_backend::{BackendError, MinedHeight};

use super::node_bytes::FromNodeBytes;

/// A verbose `getrawtransaction` answer for one transaction id.
pub(crate) struct FetchedTransaction {
    id: transaction::Hash,
    object: Box<TransactionObject>,
}

impl FetchedTransaction {
    /// Reads the answer of the node for `id`. Returns [`BackendError::Unexpected`] if the answer
    /// is not verbose.
    pub(crate) fn from_response(
        id: transaction::Hash,
        response: GetRawTransactionResponse,
    ) -> Result<Self, BackendError> {
        let GetRawTransactionResponse::Object(object) = response else {
            return Err(BackendError::Unexpected(
                "remote zakura sent a raw transaction for a verbose request".into(),
            ));
        };
        Ok(Self { id, object })
    }

    /// Returns the mined height classification, or `None` for a mempool transaction.
    ///
    /// A node height of `-1` identifies a transaction mined on a side chain (`MinedHeight::SideChain`)
    /// rather than the best chain.
    pub(crate) fn height(&self) -> Result<Option<MinedHeight>, BackendError> {
        let Some(height) = self.object.height() else {
            return Ok(None);
        };
        if height == -1 {
            return Ok(Some(MinedHeight::SideChain));
        }
        u32::try_from(height).map(block::Height).map(MinedHeight::BestChain).map(Some).map_err(
            |_| {
                BackendError::Unexpected(format!(
                    "remote zakura sent invalid transaction height {height} for {}",
                    self.id
                ))
            },
        )
    }

    /// Decodes the transaction. Its id must be the id of the request.
    pub(crate) async fn decode(self) -> Result<Transaction, BackendError> {
        let transaction = Transaction::from_node_bytes(self.object.hex().as_ref().to_vec()).await?;
        if transaction.hash() != self.id {
            return Err(BackendError::Unexpected(format!(
                "remote zakura sent transaction {} for {}",
                transaction.hash(),
                self.id
            )));
        }
        Ok(transaction)
    }
}
