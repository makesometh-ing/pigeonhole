//! `TypeID` prefixes for bots, channels, threads, and replies.

use type_safe_id::{StaticType, TypeSafeId};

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
