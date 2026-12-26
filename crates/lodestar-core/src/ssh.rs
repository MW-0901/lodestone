//! One SSH connection to a device.
use crate::Result;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect, client};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

pub enum Login<'a> {
    Password(&'a str),
    Key(&'a PrivateKey),
}

pub struct Output {
    pub code: Option<u32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The output if the command succeeded, otherwise what it complained about.
    pub fn ok(self, doing: &str) -> Result<String> {
        if self.code == Some(0) {
            return Ok(self.stdout);
        }
        let why = [&self.stderr, &self.stdout]
            .into_iter()
            .find_map(|s| s.trim().lines().last())
            .unwrap_or("the connection dropped");
        Err(format!("{doing} failed: {why}"))
    }
}

struct Handler {
    /// Fingerprint this device had last time; anything else is refused.
    expected: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        let print = key.fingerprint(HashAlg::Sha256).to_string();
        let ok = self.expected.as_ref().is_none_or(|e| *e == print);
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(print);
        Ok(ok)
    }
}

pub struct Session {
    handle: client::Handle<Handler>,
    /// The device's host key, to save the first time.
    pub host_key: String,
}

impl Session {
    pub async fn connect(
        host: &str,
        port: u16,
        user: &str,
        login: Login<'_>,
        host_key: Option<&str>,
    ) -> Result<Self> {
        let seen = Arc::new(Mutex::new(None));
        let handler = Handler {
            expected: host_key.map(str::to_owned),
            seen: seen.clone(),
        };
        let mut config = client::Config::default();
        config.keepalive_interval = Some(Duration::from_secs(10));
        let config = Arc::new(config);
        let connecting = client::connect(config, (host, port), handler);
        let result = tokio::time::timeout(CONNECT_TIMEOUT, connecting).await;
        let print = seen.lock().unwrap_or_else(|e| e.into_inner()).take();
        let mut handle = match result {
            Err(_) => {
                return Err(format!(
                    "{host} didn't answer. Is it on, and on this network?"
                ));
            }
            Ok(Err(_)) if host_key.is_some() && print.is_some() && print.as_deref() != host_key => {
                return Err(format!(
                    "{host} isn't the device you added: its identity changed. If you reinstalled \
                     it, remove it here and add it again."
                ));
            }
            Ok(Err(russh::Error::IO(e))) if e.to_string().contains("lookup") => {
                return Err(format!(
                    "Can't find {host} on this network. Check the spelling, or use its IP address."
                ));
            }
            Ok(Err(russh::Error::IO(e))) => return Err(format!("Can't reach {host}: {e}")),
            Ok(Err(e)) => return Err(format!("Can't connect to {host}: {e}")),
            Ok(Ok(h)) => h,
        };
        let auth = match login {
            Login::Password(p) => handle.authenticate_password(user, p).await,
            Login::Key(k) => {
                let hash = match k.algorithm() {
                    Algorithm::Rsa { .. } => {
                        let best = handle.best_supported_rsa_hash().await;
                        best.map_err(|e| e.to_string())?.flatten()
                    }
                    _ => None,
                };
                let key = PrivateKeyWithHashAlg::new(Arc::new(k.clone()), hash);
                handle.authenticate_publickey(user, key).await
            }
        }
        .map_err(|e| format!("Signing in to {host} failed: {e}"))?;
        if !auth.success() {
            return Err(match login {
                Login::Password(_) => format!("{host} didn't accept that username and password."),
                Login::Key(_) => format!("{host} didn't accept Lodestar's key for {user}."),
            });
        }
        Ok(Self {
            handle,
            host_key: print.unwrap_or_default(),
        })
    }

    /// Runs a command, sending `input` to it, and gives up after `limit`.
    pub async fn run(&self, command: &str, input: &[u8], limit: Duration) -> Result<Output> {
        let work = async {
            let mut ch = self.handle.channel_open_session().await?;
            ch.exec(true, command).await?;
            if !input.is_empty() {
                ch.data(input).await?;
            }
            ch.eof().await?;
            let (mut out, mut err, mut code) = (Vec::new(), Vec::new(), None);
            while let Some(msg) = ch.wait().await {
                match msg {
                    ChannelMsg::Data { data } => out.extend_from_slice(&data),
                    ChannelMsg::ExtendedData { data, .. } => err.extend_from_slice(&data),
                    ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
                    _ => {}
                }
            }
            Ok::<_, russh::Error>(Output {
                code,
                stdout: String::from_utf8_lossy(&out).into_owned(),
                stderr: String::from_utf8_lossy(&err).into_owned(),
            })
        };
        match tokio::time::timeout(limit, work).await {
            Ok(r) => r.map_err(|e| format!("Lost the connection: {e}")),
            Err(_) => Err("The device stopped answering.".into()),
        }
    }

    /// Runs a command and hands over what it prints as it comes. Gives up when nothing has come for
    /// `patience`, or when `take` fails. The output has no `stdout`.
    pub async fn stream(
        &self,
        command: &str,
        patience: Duration,
        mut take: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<Output> {
        let lost = |e: russh::Error| format!("Lost the connection: {e}");
        let mut ch = self.handle.channel_open_session().await.map_err(lost)?;
        ch.exec(true, command).await.map_err(lost)?;
        ch.eof().await.map_err(lost)?;
        let (mut err, mut code) = (Vec::new(), None);
        loop {
            let next = tokio::time::timeout(patience, ch.wait()).await;
            match next.map_err(|_| "The device stopped answering.")? {
                Some(ChannelMsg::Data { data }) => take(&data)?,
                Some(ChannelMsg::ExtendedData { data, .. }) => err.extend_from_slice(&data),
                Some(ChannelMsg::ExitStatus { exit_status }) => code = Some(exit_status),
                Some(_) => {}
                None => break,
            }
        }
        Ok(Output {
            code,
            stdout: String::new(),
            stderr: String::from_utf8_lossy(&err).into_owned(),
        })
    }

    pub async fn close(self) {
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await;
    }
}
