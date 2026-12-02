//! Request extractors with REST API error responses.

use std::str::FromStr;

use axum::Json;
use axum::extract::path::ErrorKind;
use axum::extract::rejection::PathRejection;
use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request};
use axum::http::request::Parts;
use pigeonhole_domain::{BotId, ChannelId, ReplyId, ThreadId};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

use crate::error::{ApiError, FieldError};

#[derive(Debug)]
pub(crate) struct ApiJson<T>(pub(crate) T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let Json(body) = Json::from_request(req, state).await?;
        Ok(Self(body))
    }
}

#[derive(Debug)]
pub(crate) struct ApiQuery<T>(pub(crate) T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for ApiQuery<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Query(query) = Query::from_request_parts(parts, state)
            .await
            .map_err(|_error| ApiError::bad_query())?;
        Ok(Self(query))
    }
}

#[derive(Debug)]
pub(crate) struct ApiPath<T>(pub(crate) T);

pub(crate) trait PathId: FromStr {
    const FIELD: &'static str;
}

impl PathId for ChannelId {
    const FIELD: &'static str = "channel_id";
}

impl PathId for BotId {
    const FIELD: &'static str = "bot_id";
}

impl PathId for ThreadId {
    const FIELD: &'static str = "thread_id";
}

impl PathId for ReplyId {
    const FIELD: &'static str = "reply_id";
}

impl<T: PathId, S: Send + Sync> FromRequestParts<S> for ApiPath<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Path(value) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_error| invalid_path_id(T::FIELD))?;
        parse_id(&value, T::FIELD).map(Self)
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ApiPath<(BotId, BotId)> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        path_ids(parts, state, "other_bot_id").await.map(Self)
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ApiPath<(ChannelId, BotId)> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        path_ids(parts, state, BotId::FIELD).await.map(Self)
    }
}

async fn path_ids<A: PathId, B: PathId, S: Send + Sync>(
    parts: &mut Parts,
    state: &S,
    second_field: &str,
) -> Result<(A, B), ApiError> {
    let Path((first, second)) = Path::<(String, String)>::from_request_parts(parts, state)
        .await
        .map_err(|error| {
            if let PathRejection::FailedToDeserializePathParams(error) = error
                && let ErrorKind::InvalidUtf8InPathParam { key, .. } = error.kind()
            {
                return invalid_path_id(key);
            }
            invalid_path_id("path")
        })?;
    Ok((
        parse_id(&first, A::FIELD)?,
        parse_id(&second, second_field)?,
    ))
}

fn parse_id<T: PathId>(value: &str, field: &str) -> Result<T, ApiError> {
    value.parse().map_err(|_error| invalid_path_id(field))
}

fn invalid_path_id(field: &str) -> ApiError {
    ApiError::validation(vec![FieldError {
        field: field.to_owned(),
        problem: "Must be a TypeID with the expected prefix.".into(),
    }])
}

pub(crate) fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

pub(crate) fn text_error(field: &str, value: &str, min: usize, max: usize) -> Option<FieldError> {
    let problem = if value.contains('\0') {
        "Must not contain U+0000.".into()
    } else if !(min..=max).contains(&value.chars().count()) {
        format!("Must contain {min} to {max} Unicode code points.").into()
    } else {
        return None;
    };
    Some(FieldError {
        field: field.to_owned(),
        problem,
    })
}
