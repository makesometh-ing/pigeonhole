use std::fmt::Display;

use axum::http::Method;
use pigeonhole_domain::{BotId, ChannelId, MessageId, ReplyId, ThreadId};

use crate::operator::Operator;

pub(crate) enum AffectedIds<'a> {
    Thread {
        channel_id: ChannelId,
        thread_id: ThreadId,
    },
    Reply {
        channel_id: ChannelId,
        thread_id: ThreadId,
        reply_id: ReplyId,
        parent_id: MessageId,
    },
    Other {
        method: &'a Method,
        ids: &'a [&'a dyn Display],
    },
}

impl<'a> From<(&'a Method, &'a [&'a dyn Display])> for AffectedIds<'a> {
    fn from((method, ids): (&'a Method, &'a [&'a dyn Display])) -> Self {
        Self::Other { method, ids }
    }
}

/// Logs a committed admin API write with `event.name`, `operator.username`, and `http.route`.
///
/// `admin.thread.posted` includes `channel_id` and `thread_id`.
/// `admin.reply.posted` adds `reply_id` and `parent_id`.
/// `admin.write.completed` includes `http.request.method` and `affected_ids`.
/// Each event includes `as_bot_id` when supplied.
pub(crate) fn write<'a>(
    operator: &Operator,
    route: &str,
    ids: impl Into<AffectedIds<'a>>,
    as_bot_id: Option<BotId>,
) {
    let username = operator.username();
    let as_bot_id = as_bot_id.as_ref().map(tracing::field::display);
    match ids.into() {
        AffectedIds::Thread {
            channel_id,
            thread_id,
        } => tracing::info!(
            name: "admin.thread.posted", {
                event.name = "admin.thread.posted",
                operator.username = username,
                http.route = route,
                %channel_id,
                %thread_id,
                as_bot_id,
            }, "Operator posted a thread."
        ),
        AffectedIds::Reply {
            channel_id,
            thread_id,
            reply_id,
            parent_id,
        } => tracing::info!(
            name: "admin.reply.posted", {
                event.name = "admin.reply.posted",
                operator.username = username,
                http.route = route,
                %channel_id,
                %thread_id,
                %reply_id,
                %parent_id,
                as_bot_id,
            }, "Operator posted a reply."
        ),
        AffectedIds::Other { method, ids } => {
            let affected_ids: Vec<_> = ids.iter().map(ToString::to_string).collect();
            tracing::info!(
                name: "admin.write.completed", {
                    event.name = "admin.write.completed",
                    operator.username = username,
                    http.request.method = %method,
                    http.route = route,
                    ?affected_ids,
                    as_bot_id,
                }, "Admin API write completed."
            );
        }
    }
}
