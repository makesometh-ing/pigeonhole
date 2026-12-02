//! JSON request bodies with REST API error responses.

use axum::Json;
use axum::extract::{FromRequest, Request};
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
