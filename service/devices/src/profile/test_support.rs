//! Helpers that tests of several profiles share.

use std::sync::mpsc;

use crate::tunnel::message::Message;

/// The output reports waiting in `rx`; panics on any other message.
pub(crate) fn sent(rx: &mpsc::Receiver<Message>) -> Vec<Vec<u8>> {
    rx.try_iter()
        .map(|m| match m {
            Message::OutputReport { report, .. } => report,
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}
