use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use sea_orm::sea_query::IntoValueTuple;
use sea_orm::{ConnectionTrait, Cursor, SelectorTrait};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::error::ApiError;

/// Number of results to return when the client omits the limit.
pub const DEFAULT_LIMIT: u64 = 50;
/// Maximum number of results a client can request in one page.
pub const MAX_LIMIT: u64 = 200;
/// Minimum number of results a client can request in one page.
pub const MIN_LIMIT: u64 = 1;

#[derive(Deserialize)]
pub(crate) struct PageQuery {
    limit: Option<String>,
    cursor: Option<String>,
}

pub(crate) struct PageRequest<K = Uuid> {
    limit: u64,
    after: Option<K>,
}

#[derive(Serialize)]
pub(crate) struct Page<T> {
    data: Vec<T>,
    next_cursor: Option<String>,
}

impl<T> Page<T> {
    pub(crate) fn map<U>(self, map: impl FnMut(T) -> U) -> Page<U> {
        Page {
            data: self.data.into_iter().map(map).collect(),
            next_cursor: self.next_cursor,
        }
    }

    pub(crate) fn try_map<U, E>(self, map: impl FnMut(T) -> Result<U, E>) -> Result<Page<U>, E> {
        Ok(Page {
            data: self.data.into_iter().map(map).collect::<Result<_, _>>()?,
            next_cursor: self.next_cursor,
        })
    }
}

pub(crate) trait CursorKey: Copy + IntoValueTuple {
    fn decode(bytes: &[u8]) -> Option<Self>;
    fn encode(self) -> impl AsRef<[u8]>;
}

impl CursorKey for Uuid {
    fn decode(bytes: &[u8]) -> Option<Self> {
        Self::from_slice(bytes).ok()
    }

    fn encode(self) -> impl AsRef<[u8]> {
        *self.as_bytes()
    }
}

impl CursorKey for (DateTime<Utc>, Uuid) {
    fn decode(bytes: &[u8]) -> Option<Self> {
        let (time, id) = bytes.split_at_checked(size_of::<i64>())?;
        let micros = i64::from_be_bytes(time.try_into().ok()?);
        Some((DateTime::from_timestamp_micros(micros)?, Uuid::decode(id)?))
    }

    fn encode(self) -> impl AsRef<[u8]> {
        // Keep microseconds in the cursor to resume from the exact sort position.
        let (time, id) = self;
        let mut bytes = [0; size_of::<i64>() + size_of::<Uuid>()];
        let (time_bytes, id_bytes) = bytes.split_at_mut(size_of::<i64>());
        time_bytes.copy_from_slice(&time.timestamp_micros().to_be_bytes());
        id_bytes.copy_from_slice(id.as_bytes());
        bytes
    }
}

impl<K: CursorKey> PageRequest<K> {
    pub(crate) async fn fetch<S: SelectorTrait>(
        &self,
        cursor: &mut Cursor<S>,
        db: &impl ConnectionTrait,
        request_id: &RequestId,
        key: impl FnOnce(&S::Item) -> K,
    ) -> Result<Page<S::Item>, ApiError> {
        let limit = self.limit;
        if let Some(after) = self.after {
            cursor.after(after);
        }

        let mut data = cursor
            .first(limit + 1)
            .all(db)
            .await
            .map_err(|error| ApiError::internal(request_id, error))?;
        let next_cursor = if u64::try_from(data.len()) == Ok(limit + 1) {
            data.pop();
            data.last()
                .map(|row| URL_SAFE_NO_PAD.encode(key(row).encode()))
        } else {
            None
        };
        Ok(Page { data, next_cursor })
    }
}

impl PageQuery {
    pub(crate) fn parse<K: CursorKey>(&self) -> Result<PageRequest<K>, ApiError> {
        Ok(PageRequest {
            limit: self.limit()?,
            after: self.cursor()?,
        })
    }

    fn limit(&self) -> Result<u64, ApiError> {
        let Some(limit) = &self.limit else {
            return Ok(DEFAULT_LIMIT);
        };
        limit
            .parse()
            .ok()
            .filter(|limit| (MIN_LIMIT..=MAX_LIMIT).contains(limit))
            .ok_or_else(|| ApiError::invalid_field("limit", "Must be an integer from 1 to 200."))
    }

    fn cursor<K: CursorKey>(&self) -> Result<Option<K>, ApiError> {
        self.cursor
            .as_ref()
            .map(|cursor| {
                URL_SAFE_NO_PAD
                    .decode(cursor)
                    .ok()
                    .and_then(|bytes| K::decode(&bytes))
                    .ok_or_else(|| ApiError::invalid_field("cursor", "Must be a valid cursor."))
            })
            .transpose()
    }
}
