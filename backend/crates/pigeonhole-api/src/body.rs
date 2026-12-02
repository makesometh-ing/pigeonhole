//! Request extractors with REST API error responses.

use std::str::FromStr;

use axum::Json;
use axum::extract::{FromRequest, FromRequestParts, Path, Request};
use axum::http::request::Parts;
use pigeonhole_domain::ChannelId;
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
pub(crate) struct ApiPath<T>(pub(crate) T);

pub(crate) trait PathId: FromStr {
    const FIELD: &'static str;
}

impl PathId for ChannelId {
    const FIELD: &'static str = "channel_id";
}

impl<T: PathId, S: Send + Sync> FromRequestParts<S> for ApiPath<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let invalid_id = || {
            ApiError::validation(vec![FieldError {
                field: T::FIELD.to_owned(),
                problem: "Must be a TypeID with the expected prefix.".into(),
            }])
        };
        let Path(value) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_error| invalid_id())?;
        value.parse().map(Self).map_err(|_error| invalid_id())
    }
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
