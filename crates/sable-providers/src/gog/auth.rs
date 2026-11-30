//! GOG Galaxy OAuth. The Galaxy client credentials are public and shared by every
//! third-party GOG client.

use sable_core::SableError;
use serde::{Deserialize, Serialize};

use super::{Endpoints, network};
use crate::secrets::SecretStore;

pub const CLIENT_ID: &str = "46899977096215655";
pub const CLIENT_SECRET: &str = "9d85c43b1482497dbbce61f6e4aa173a433796eeae2ca8c5f6129f2dc4de46d9";
pub const REDIRECT_URI: &str = "https://embed.gog.com/on_login_success?origin=client";
const REDIRECT_ENC: &str = "https%3A%2F%2Fembed.gog.com%2Fon_login_success%3Forigin%3Dclient";
const KEYRING_SERVICE: &str = "gog";
const KEYRING_ACCOUNT: &str = "credentials";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    pub access_token: String,
    pub refresh_token: String,
    pub user_id: String,
    pub expires_at: i64,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    user_id: String,
}

pub struct GogAuth<'a> {
    pub endpoints: &'a Endpoints,
    pub client: &'a reqwest::Client,
    pub secrets: &'a dyn SecretStore,
}

pub fn login_url(endpoints: &Endpoints) -> String {
    format!(
        "{}/auth?client_id={CLIENT_ID}&redirect_uri={REDIRECT_ENC}&response_type=code&layout=client2",
        endpoints.auth
    )
}

/// Extracts the authorization code from the redirect URL (or returns the input if bare).
pub fn code_from_redirect(input: &str) -> String {
    input
        .split(['?', '&'])
        .find_map(|p| p.strip_prefix("code="))
        .unwrap_or(input)
        .trim()
        .into()
}

impl GogAuth<'_> {
    /// The token endpoint takes the authorization code or refresh token in the query
    /// string, so its errors are reported without the URL.
    async fn fetch_token(&self, params: &[(&str, &str)]) -> Result<TokenResponse, SableError> {
        let redact = |e: reqwest::Error| network(e.without_url());
        self.client
            .get(format!("{}/token", self.endpoints.auth))
            .query(params)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(redact)?
            .json()
            .await
            .map_err(redact)
    }

    async fn token(&self, params: &[(&str, &str)]) -> Result<Credentials, SableError> {
        let resp = self.fetch_token(params).await?;
        let creds = Credentials {
            access_token: resp.access_token,
            refresh_token: resp.refresh_token,
            user_id: resp.user_id,
            expires_at: sable_core::time::unix_now() + resp.expires_in,
        };
        let json = serde_json::to_string(&creds).map_err(SableError::internal)?;
        self.secrets
            .set(KEYRING_SERVICE, KEYRING_ACCOUNT, &json)
            .await?;
        Ok(creds)
    }

    pub async fn exchange_code(&self, code: &str) -> Result<Credentials, SableError> {
        self.token(&[
            ("client_id", CLIENT_ID),
            ("client_secret", CLIENT_SECRET),
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT_URI),
        ])
        .await
    }

    pub async fn stored(&self) -> Result<Option<Credentials>, SableError> {
        let Some(json) = self.secrets.get(KEYRING_SERVICE, KEYRING_ACCOUNT).await? else {
            return Ok(None);
        };
        serde_json::from_str(&json)
            .map(Some)
            .map_err(|e| SableError::Keyring {
                message: e.to_string(),
            })
    }

    /// Valid credentials, refreshing the access token when it expires within a minute.
    pub async fn credentials(&self) -> Result<Credentials, SableError> {
        let creds = self.stored().await?.ok_or_else(|| SableError::Keyring {
            message: "not signed in to GOG".into(),
        })?;
        if creds.expires_at > sable_core::time::unix_now() + 60 {
            return Ok(creds);
        }
        self.token(&[
            ("client_id", CLIENT_ID),
            ("client_secret", CLIENT_SECRET),
            ("grant_type", "refresh_token"),
            ("refresh_token", &creds.refresh_token),
        ])
        .await
    }

    /// A token for a game's own Galaxy client id, used by cloud saves.
    pub async fn game_token(
        &self,
        client_id: &str,
        client_secret: &str,
    ) -> Result<String, SableError> {
        let creds = self.credentials().await?;
        let resp = self
            .fetch_token(&[
                ("client_id", client_id),
                ("client_secret", client_secret),
                ("grant_type", "refresh_token"),
                ("refresh_token", creds.refresh_token.as_str()),
                ("without_new_session", "1"),
            ])
            .await?;
        Ok(resp.access_token)
    }
}
