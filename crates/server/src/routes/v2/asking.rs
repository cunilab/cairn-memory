//! Who asks, for every route of 0.2.0.

use crate::AppState;
use crate::error::ApiError;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use cairn_core::account::Account;
use cairn_core::v2::at::{At, HEADER};
use cairn_store::v2::{Asker, V2};

/// Handler argument: an agent with a device key, or a person in the app.
pub struct Asking {
    pub v2: V2,
    pub account: Account,
    pub who: Asker,
}

impl FromRequestParts<AppState> for Asking {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let caller = state.caller(&parts.headers).await?;
        let header = parts.headers.get(HEADER);
        let at = match (&caller.device_id, header) {
            // The app shows a person their own things, and never speaks for a session.
            (None, None) => At::default(),
            (None, Some(_)) => {
                return Err(ApiError::invalid(format!(
                    "the app doesn't send the header `{HEADER}`"
                )));
            }
            (Some(_), None) => {
                return Err(ApiError::invalid(format!(
                    "say where you are, in the header `{HEADER}`"
                )));
            }
            (Some(_), Some(header)) => At::parse(header.to_str().unwrap_or_default())?,
        };
        let who = Asker {
            account: caller.account.person_id.clone(),
            app: caller.device_id.is_none(),
            device: caller.device_id,
            at,
        };
        let v2 = state.v2.clone().expect("the routes of 0.2.0 exist");
        Ok(Self {
            who: v2.recognize(who).await?,
            v2,
            account: caller.account,
        })
    }
}
