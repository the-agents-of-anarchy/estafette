//! What one member hands another whole, acknowledged and counted once, and what a message and a file tell alike.

use crate::wire::{Message, MessageId, Request, SentFile, WirePublicKey};

/// A message or a file on its way to a member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transfer {
    Message(Message),
    File(SentFile),
}

/// Which of the two a transfer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind {
    Message,
    File,
}

/// What stands on a transfer of either kind around what it carries, with how many bytes that is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Envelope<'transfer> {
    pub kind: TransferKind,
    pub id: MessageId,
    pub to: WirePublicKey,
    pub handle: &'transfer str,
    pub attached: bool,
    pub sent_at: u64,
    pub bytes: usize,
}

impl<'transfer> From<&'transfer Message> for Envelope<'transfer> {
    fn from(message: &'transfer Message) -> Self {
        Self {
            kind: TransferKind::Message,
            id: message.id,
            to: message.to,
            handle: &message.handle,
            attached: message.attached,
            sent_at: message.sent_at,
            bytes: message.body.len(),
        }
    }
}

impl<'transfer> From<&'transfer SentFile> for Envelope<'transfer> {
    fn from(file: &'transfer SentFile) -> Self {
        Self {
            kind: TransferKind::File,
            id: file.id,
            to: file.to,
            handle: &file.handle,
            attached: file.attached,
            sent_at: file.sent_at,
            bytes: file.contents.len(),
        }
    }
}

impl Transfer {
    /// What stands on the transfer.
    #[must_use]
    pub fn envelope(&self) -> Envelope<'_> {
        match self {
            Self::Message(message) => message.into(),
            Self::File(file) => file.into(),
        }
    }
}

impl From<Message> for Transfer {
    fn from(message: Message) -> Self {
        Self::Message(message)
    }
}

impl From<Transfer> for Request {
    fn from(transfer: Transfer) -> Self {
        match transfer {
            Transfer::Message(message) => Self::Message(message),
            Transfer::File(file) => Self::File(file),
        }
    }
}
