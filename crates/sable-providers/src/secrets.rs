//! Store credentials in the Secret Service keyring (or portal file keyring in Flatpak).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

use sable_core::SableError;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait SecretStore: Send + Sync {
    fn get<'a>(
        &'a self,
        svc: &'a str,
        acc: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, SableError>>;
    fn set<'a>(
        &'a self,
        svc: &'a str,
        acc: &'a str,
        val: &'a str,
    ) -> BoxFuture<'a, Result<(), SableError>>;
    fn delete<'a>(&'a self, svc: &'a str, acc: &'a str) -> BoxFuture<'a, Result<(), SableError>>;
}

fn keyring_error(err: impl std::fmt::Display) -> SableError {
    SableError::Keyring {
        message: err.to_string(),
    }
}

fn attrs<'a>(svc: &'a str, acc: &'a str) -> HashMap<&'a str, &'a str> {
    HashMap::from([
        ("application", "dev.sable.Launcher"),
        ("service", svc),
        ("account", acc),
    ])
}

/// The user's login keyring through `oo7`.
pub struct Keyring {
    inner: oo7::Keyring,
}

impl Keyring {
    pub async fn open() -> Result<Self, SableError> {
        let inner = oo7::Keyring::new().await.map_err(keyring_error)?;
        inner.unlock().await.map_err(keyring_error)?;
        Ok(Self { inner })
    }
}

impl SecretStore for Keyring {
    fn get<'a>(
        &'a self,
        svc: &'a str,
        acc: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, SableError>> {
        Box::pin(async move {
            let items = self
                .inner
                .search_items(&attrs(svc, acc))
                .await
                .map_err(keyring_error)?;
            let Some(item) = items.first() else {
                return Ok(None);
            };
            let secret = item.secret().await.map_err(keyring_error)?;
            String::from_utf8(secret.as_bytes().to_vec())
                .map(Some)
                .map_err(|_| keyring_error("stored secret is not UTF-8"))
        })
    }

    fn set<'a>(
        &'a self,
        svc: &'a str,
        acc: &'a str,
        val: &'a str,
    ) -> BoxFuture<'a, Result<(), SableError>> {
        Box::pin(async move {
            let label = format!("Sable: {svc} ({acc})");
            self.inner
                .create_item(&label, &attrs(svc, acc), val, true)
                .await
                .map_err(keyring_error)
        })
    }

    fn delete<'a>(&'a self, svc: &'a str, acc: &'a str) -> BoxFuture<'a, Result<(), SableError>> {
        Box::pin(async move {
            self.inner
                .delete(&attrs(svc, acc))
                .await
                .map_err(keyring_error)
        })
    }
}

/// In-process store for tests and for sessions without a keyring daemon.
#[derive(Default)]
pub struct MemoryStore {
    items: Mutex<HashMap<(String, String), String>>,
}

impl SecretStore for MemoryStore {
    fn get<'a>(
        &'a self,
        svc: &'a str,
        acc: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, SableError>> {
        let val = self
            .items
            .lock()
            .ok()
            .and_then(|m| m.get(&(svc.into(), acc.into())).cloned());
        Box::pin(async move { Ok(val) })
    }

    fn set<'a>(
        &'a self,
        svc: &'a str,
        acc: &'a str,
        val: &'a str,
    ) -> BoxFuture<'a, Result<(), SableError>> {
        if let Ok(mut m) = self.items.lock() {
            m.insert((svc.into(), acc.into()), val.into());
        }
        Box::pin(async { Ok(()) })
    }

    fn delete<'a>(&'a self, svc: &'a str, acc: &'a str) -> BoxFuture<'a, Result<(), SableError>> {
        if let Ok(mut m) = self.items.lock() {
            m.remove(&(svc.into(), acc.into()));
        }
        Box::pin(async { Ok(()) })
    }
}
