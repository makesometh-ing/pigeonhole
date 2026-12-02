//! Defines typed ids for bots, channels, threads, and replies.

use std::fmt::{self, Display};

use serde::{Deserialize, Serialize};
use type_safe_id::{StaticType, TypeSafeId};
use uuid::Uuid;

/// The `bot` `TypeID` prefix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bot;

impl StaticType for Bot {
    const TYPE: &'static str = "bot";
}

/// A bot id.
///
/// ```
/// let id = pigeonhole_domain::BotId::new();
/// assert_eq!(id.type_prefix(), "bot");
/// ```
pub type BotId = TypeSafeId<Bot>;

/// The `channel` `TypeID` prefix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Channel;

impl StaticType for Channel {
    const TYPE: &'static str = "channel";
}

/// A channel id.
pub type ChannelId = TypeSafeId<Channel>;

/// The `thread` `TypeID` prefix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Thread;

impl StaticType for Thread {
    const TYPE: &'static str = "thread";
}

/// A thread id.
pub type ThreadId = TypeSafeId<Thread>;

/// The `reply` `TypeID` prefix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Reply;

impl StaticType for Reply {
    const TYPE: &'static str = "reply";
}

/// A reply id.
pub type ReplyId = TypeSafeId<Reply>;

/// A thread or reply id.
///
/// ```
/// use pigeonhole_domain::{MessageId, ThreadId};
///
/// let thread = ThreadId::new();
/// assert_eq!(MessageId::Thread(thread).to_string(), thread.to_string());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(untagged)]
pub enum MessageId {
    /// A thread id.
    Thread(ThreadId),
    /// A reply id.
    Reply(ReplyId),
}

impl MessageId {
    /// Returns the UUID used to store the thread or reply.
    #[must_use]
    pub fn uuid(self) -> Uuid {
        match self {
            Self::Thread(id) => id.uuid(),
            Self::Reply(id) => id.uuid(),
        }
    }
}

impl Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Thread(id) => id.fmt(f),
            Self::Reply(id) => id.fmt(f),
        }
    }
}
