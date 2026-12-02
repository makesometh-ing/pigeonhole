use std::collections::{HashMap, HashSet};

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::Utc;
use pigeonhole_domain::{BotId, MessageId};
use pigeonhole_entity::{channel, inbox_item, message};
use sea_orm::sea_query::LockType;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseTransaction, DbBackend, DbErr, EntityTrait,
    FromQueryResult, QueryFilter, QueryOrder, QuerySelect, QueryTrait, Statement,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::body::ApiJson;
use crate::bot::Bot;
use crate::error::{ApiError, FieldError};
use crate::write::begin_write;

// Maximum marks in one request.
// This caps the number of messages and inbox items the server can lock in one request.
const MAX_MARKS: usize = 200;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MarkRequest {
    messages: Vec<Mark>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    message_id: MessageId,
    revision: i64,
}

#[derive(FromQueryResult)]
struct MarkMessage {
    id: Uuid,
    kind: message::MessageKind,
    revision: i32,
}

#[derive(Serialize)]
struct MarkResponse {
    results: Vec<MarkResult>,
}

#[derive(Serialize)]
struct MarkResult {
    message_id: MessageId,
    outcome: Outcome,
    state: Option<inbox_item::State>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Updated,
    Unchanged,
    Stale,
    NotFound,
}

impl MarkRequest {
    fn validate(&self) -> Result<(), ApiError> {
        if !(1..=MAX_MARKS).contains(&self.messages.len()) {
            return Err(ApiError::validation(vec![FieldError {
                field: "messages".to_owned(),
                problem: "Must contain 1 to 200 messages.".into(),
            }]));
        }
        let errors: Vec<_> = self
            .messages
            .iter()
            .enumerate()
            .filter(|(_, mark)| mark.revision < 1)
            .map(|(index, _)| revision_error(index, "Must be at least 1."))
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ApiError::validation(errors))
        }
    }
}

fn revision_error(index: usize, problem: &'static str) -> FieldError {
    FieldError {
        field: format!("messages[{index}].revision"),
        problem: problem.into(),
    }
}

pub(crate) async fn mark(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiJson(request): ApiJson<MarkRequest>,
) -> Result<Response, ApiError> {
    request.validate()?;
    let internal = |error| ApiError::internal(&request_id, error);
    let transaction = begin_write(&state.db).await.map_err(internal)?;
    let messages = lock_messages(caller.id, &request.messages, &transaction)
        .await
        .map_err(internal)?;

    let errors: Vec<_> = request
        .messages
        .iter()
        .enumerate()
        .filter(|(_, mark)| {
            find_message(&messages, mark.message_id)
                .is_some_and(|message| mark.revision > i64::from(message.revision))
        })
        .map(|(index, _)| revision_error(index, "Must be at most the current revision."))
        .collect();
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut updated = update_inbox_items(caller.id, &request.messages, &messages, &transaction)
        .await
        .map_err(internal)?;
    let mut states = inbox_item_states(caller.id, &messages, &updated, &transaction)
        .await
        .map_err(internal)?;
    transaction.commit().await.map_err(internal)?;

    // Rebuild outcomes in request order from the state before the batch.
    states.extend(updated.iter().map(|&id| (id, inbox_item::State::New)));
    let results = request
        .messages
        .iter()
        .map(|mark| mark_result(mark, &messages, &mut updated, &mut states))
        .collect();
    Ok(crate::json(StatusCode::OK, MarkResponse { results }))
}

async fn lock_messages(
    bot_id: BotId,
    marks: &[Mark],
    transaction: &DatabaseTransaction,
) -> Result<HashMap<Uuid, MarkMessage>, DbErr> {
    let inbox_items = inbox_item::Entity::find()
        .filter(inbox_item::Column::BotId.eq(bot_id.uuid()))
        .filter(
            inbox_item::Column::MessageId.is_in(marks.iter().map(|mark| mark.message_id.uuid())),
        )
        .select_only();
    // Lock the channels first.
    // Channel deletion, access changes, and unfollows take the channel lock first too.
    let channels = channel::Entity::find()
        .filter(channel::Column::DeletedAt.is_null())
        .filter(
            channel::Column::Id.in_subquery(
                inbox_items
                    .clone()
                    .column(inbox_item::Column::ChannelId)
                    .into_query(),
            ),
        )
        .select_only()
        .column(channel::Column::Id)
        .order_by_asc(channel::Column::Id)
        .lock(LockType::KeyShare)
        .into_tuple::<Uuid>()
        .all(transaction)
        .await?;
    // Take shared locks on messages in id order. A message delete uses the same order.
    let messages = message::Entity::find()
        .filter(message::Column::DeletedAt.is_null())
        .filter(message::Column::ChannelId.is_in(channels))
        .filter(
            message::Column::Id.in_subquery(
                inbox_items
                    .column(inbox_item::Column::MessageId)
                    .into_query(),
            ),
        )
        .select_only()
        .columns([
            message::Column::Id,
            message::Column::Kind,
            message::Column::Revision,
        ])
        .order_by_asc(message::Column::Id)
        .lock_shared()
        .into_model::<MarkMessage>()
        .all(transaction)
        .await?;
    Ok(messages.into_iter().map(|row| (row.id, row)).collect())
}

fn find_message(messages: &HashMap<Uuid, MarkMessage>, id: MessageId) -> Option<&MarkMessage> {
    let kind = match id {
        MessageId::Thread(_) => message::MessageKind::Thread,
        MessageId::Reply(_) => message::MessageKind::Reply,
    };
    messages
        .get(&id.uuid())
        .filter(|message| message.kind == kind)
}

async fn update_inbox_items(
    bot_id: BotId,
    marks: &[Mark],
    messages: &HashMap<Uuid, MarkMessage>,
    transaction: &DatabaseTransaction,
) -> Result<HashSet<Uuid>, DbErr> {
    let current: HashMap<_, _> = marks
        .iter()
        .filter_map(|mark| {
            let message = find_message(messages, mark.message_id)?;
            (mark.revision == i64::from(message.revision)).then_some((message.id, message.revision))
        })
        .collect();
    if current.is_empty() {
        return Ok(HashSet::new());
    }
    let (ids, revisions): (Vec<_>, Vec<_>) = current.into_iter().unzip();

    // Lock the inbox items in message id order.
    // A mark waits while another mark holds a lock on the same inbox item.
    transaction
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "WITH requested AS (
                 SELECT * FROM unnest($2::uuid[], $3::integer[]) AS marks(message_id, revision)
             ), locked AS MATERIALIZED (
                 SELECT item.message_id FROM inbox_items item
                 JOIN requested ON item.message_id = requested.message_id
                 WHERE item.bot_id = $1 AND item.state = 'new'
                 ORDER BY item.message_id FOR NO KEY UPDATE OF item
             )
             UPDATE inbox_items item SET state = 'done', done_at = $4
             FROM messages m, requested, locked
             WHERE item.bot_id = $1 AND item.message_id = locked.message_id AND item.state = 'new'
               AND m.id = item.message_id AND m.id = requested.message_id
               AND m.revision = requested.revision
             RETURNING item.message_id",
            [
                bot_id.uuid().into(),
                ids.into(),
                revisions.into(),
                Utc::now().into(),
            ],
        ))
        .await?
        .iter()
        .map(|row| row.try_get_by_index(0))
        .collect()
}

async fn inbox_item_states(
    bot_id: BotId,
    messages: &HashMap<Uuid, MarkMessage>,
    updated: &HashSet<Uuid>,
    transaction: &DatabaseTransaction,
) -> Result<HashMap<Uuid, inbox_item::State>, DbErr> {
    let ids: Vec<_> = messages
        .keys()
        .copied()
        .filter(|id| !updated.contains(id))
        .collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let states = inbox_item::Entity::find()
        .filter(inbox_item::Column::BotId.eq(bot_id.uuid()))
        .filter(inbox_item::Column::MessageId.is_in(ids))
        .select_only()
        .columns([inbox_item::Column::MessageId, inbox_item::Column::State])
        .into_tuple::<(Uuid, inbox_item::State)>()
        .all(transaction)
        .await?;
    Ok(states.into_iter().collect())
}

fn mark_result(
    mark: &Mark,
    messages: &HashMap<Uuid, MarkMessage>,
    updated: &mut HashSet<Uuid>,
    states: &mut HashMap<Uuid, inbox_item::State>,
) -> MarkResult {
    let (outcome, state) = match find_message(messages, mark.message_id)
        .and_then(|message| states.get_mut(&message.id).map(|state| (message, state)))
    {
        None => (Outcome::NotFound, None),
        Some((message, state)) => {
            let outcome = if mark.revision < i64::from(message.revision) {
                Outcome::Stale
            } else if updated.remove(&message.id) {
                *state = inbox_item::State::Done;
                Outcome::Updated
            } else {
                Outcome::Unchanged
            };
            (outcome, Some(*state))
        }
    };
    MarkResult {
        message_id: mark.message_id,
        outcome,
        state,
    }
}
