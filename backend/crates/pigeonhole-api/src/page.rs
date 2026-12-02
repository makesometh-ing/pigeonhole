//! Cursor requests and pages ordered by UUID.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sea_orm::{ConnectionTrait, Cursor, SelectorTrait};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::error::ApiError;

// See spec section 9.2 for the list limits.
const DEFAULT_LIMIT: u64 = 50;
const MAX_LIMIT: u64 = 200;

#[derive(Deserialize)]
pub(crate) struct PageQuery {
    limit: Option<String>,
    cursor: Option<String>,
}

pub(crate) struct PageRequest {
    limit: u64,
    after: Option<Uuid>,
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

impl PageRequest {
    pub(crate) async fn fetch<S: SelectorTrait>(
        &self,
        cursor: &mut Cursor<S>,
        db: &impl ConnectionTrait,
        request_id: &RequestId,
        id: impl FnOnce(&S::Item) -> Uuid,
    ) -> Result<Page<S::Item>, ApiError> {
        let limit = self.limit;
        if let Some(after) = self.after {
            cursor.after(after);
        }

        // Read one extra row to see whether another page follows.
        let mut data = cursor
            .first(limit + 1)
            .all(db)
            .await
            .map_err(|error| ApiError::internal(request_id, error))?;
        let next_cursor = if u64::try_from(data.len()) == Ok(limit + 1) {
            data.pop();
            data.last()
                .map(|row| URL_SAFE_NO_PAD.encode(id(row).as_bytes()))
        } else {
            None
        };
        Ok(Page { data, next_cursor })
    }
}

impl PageQuery {
    pub(crate) fn parse(&self) -> Result<PageRequest, ApiError> {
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
            .filter(|limit| (1..=MAX_LIMIT).contains(limit))
            .ok_or_else(|| ApiError::invalid_field("limit", "Must be an integer from 1 to 200."))
    }

    fn cursor(&self) -> Result<Option<Uuid>, ApiError> {
        self.cursor
            .as_ref()
            .map(|cursor| {
                URL_SAFE_NO_PAD
                    .decode(cursor)
                    .ok()
                    .and_then(|bytes| Uuid::from_slice(&bytes).ok())
                    .ok_or_else(|| ApiError::invalid_field("cursor", "Must be a valid cursor."))
            })
            .transpose()
    }
}
