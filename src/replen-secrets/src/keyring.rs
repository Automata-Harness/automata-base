//! OS keyring backends, a memory backend and the keyring trait.
//!
//! Credentials resolve from the OS secret store first, then the owner-only
//! credentials file, then a provider-declared environment variable. The store
//! is behind the object-safe [`Keyring`] trait so tests use a deterministic
//! in-memory backend and the production wiring installs the platform backend:
//!
//! - Linux: `secret-tool` (Secret Service) with the secret on stdin, never argv;
//! - macOS: `security` with the secret supplied through interactive stdin;
//! - Windows: PowerShell Credential Manager `CredWrite`/`CredRead`/`CredDelete`
//!   via P/Invoke with the secret on stdin, never argv;
//! - unsupported platforms: unavailable, falling through to the 0600 file.
//!
//! An unavailable keyring is not an error: headless containers have no session
//! bus and fall back to the file with the reason recorded in `secret.missing`.
//! A keyring write that is unavailable is a typed refusal when the caller
//! explicitly asked for keyring storage.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use zeroize::Zeroize;

use crate::replen_secrets::secret::Secret;

/// What a keyring backend answers on lookup.
#[derive(Debug)]
pub enum KeyringOutcome {
    /// The store has the credential.
    Found(Secret),
    /// The store answered and does not have it.
    Absent,
    /// The store could not be asked.
    Unavailable {
        /// Why, in one clause: no backend, no session bus, locked.
        reason: String,
    },
}

/// What a keyring backend answers on write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringWriteOutcome {
    /// The credential was stored.
    Stored,
    /// The store could not be written.
    Unavailable {
        /// Why writing failed.
        reason: String,
    },
}

/// What a keyring backend answers on delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringDeleteOutcome {
    /// The credential existed and was removed.
    Removed,
    /// The store answered and had no such credential.
    Absent,
    /// The store could not be asked.
    Unavailable {
        /// Why deletion failed.
        reason: String,
    },
}

/// A source of credentials in the operating system's secret store.
///
/// Object-safe on purpose: [`crate::replen_secrets::Broker`] holds a `Box<dyn Keyring>`, so a
/// caller never learns which backend is compiled in.
pub trait Keyring: Send + Sync {
    /// Ask the store for one credential.
    fn get(&self, service: &str, account: &str) -> KeyringOutcome;

    /// Store or replace one credential.
    fn set(&self, _service: &str, _account: &str, _secret: &Secret) -> KeyringWriteOutcome {
        KeyringWriteOutcome::Unavailable {
            reason: "this keyring backend is read-only".to_owned(),
        }
    }

    /// Delete one credential.
    fn delete(&self, _service: &str, _account: &str) -> KeyringDeleteOutcome {
        KeyringDeleteOutcome::Unavailable {
            reason: "this keyring backend is read-only".to_owned(),
        }
    }
}

/// The backend used when no platform store is available.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableKeyring;

impl Keyring for UnavailableKeyring {
    fn get(&self, _service: &str, _account: &str) -> KeyringOutcome {
        KeyringOutcome::Unavailable {
            reason: "no keyring backend is compiled in".to_owned(),
        }
    }
}

/// A deterministic in-memory keyring for tests and fixture hosts.
#[derive(Debug, Clone, Default)]
pub struct MemoryKeyring {
    entries: Arc<Mutex<BTreeMap<(String, String), String>>>,
}

impl MemoryKeyring {
    /// An empty in-memory store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, BTreeMap<(String, String), String>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Number of stored credentials.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries().len()
    }

    /// Whether the store is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries().is_empty()
    }

    /// Remove and zeroize every stored value.
    pub fn clear(&self) {
        let mut entries = self.entries();
        for value in entries.values_mut() {
            value.zeroize();
        }
        entries.clear();
    }
}

impl Keyring for MemoryKeyring {
    fn get(&self, service: &str, account: &str) -> KeyringOutcome {
        let entries = self.entries();
        let outcome = entries
            .get(&(service.to_owned(), account.to_owned()))
            .map_or_else(
                || KeyringOutcome::Absent,
                |value| KeyringOutcome::Found(Secret::new(value.clone())),
            );
        drop(entries);
        outcome
    }

    fn set(&self, service: &str, account: &str, secret: &Secret) -> KeyringWriteOutcome {
        let mut entries = self.entries();
        if let Some(mut previous) = entries.insert(
            (service.to_owned(), account.to_owned()),
            secret.expose().to_owned(),
        ) {
            previous.zeroize();
        }
        drop(entries);
        KeyringWriteOutcome::Stored
    }

    fn delete(&self, service: &str, account: &str) -> KeyringDeleteOutcome {
        let mut entries = self.entries();
        let outcome = entries
            .remove(&(service.to_owned(), account.to_owned()))
            .map_or(KeyringDeleteOutcome::Absent, |mut value| {
                value.zeroize();
                KeyringDeleteOutcome::Removed
            });
        drop(entries);
        outcome
    }
}

#[cfg(target_os = "linux")]
pub use platform::SecretToolKeyring;

/// The platform keyring backend selected at compile time.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemKeyring;

impl Keyring for SystemKeyring {
    fn get(&self, service: &str, account: &str) -> KeyringOutcome {
        crate::replen_secrets::keyring::platform::get(service, account)
    }

    fn set(&self, service: &str, account: &str, secret: &Secret) -> KeyringWriteOutcome {
        crate::replen_secrets::keyring::platform::set(service, account, secret)
    }

    fn delete(&self, service: &str, account: &str) -> KeyringDeleteOutcome {
        crate::replen_secrets::keyring::platform::delete(service, account)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::ffi::{OsStr, OsString};
    use std::io::Write as _;
    use std::process::{Command, Output, Stdio};

    use zeroize::Zeroize;

    use super::{KeyringDeleteOutcome, KeyringOutcome, KeyringWriteOutcome};
    use crate::replen_secrets::secret::Secret;

    /// Secret Service keyring backed by the `secret-tool` command.
    ///
    /// The credential is written to the child's stdin, never placed in argv.
    #[derive(Debug, Clone)]
    pub struct SecretToolKeyring {
        program: OsString,
    }

    impl Default for SecretToolKeyring {
        fn default() -> Self {
            Self::new()
        }
    }

    impl SecretToolKeyring {
        /// Use the `secret-tool` found on `PATH`.
        #[must_use]
        pub fn new() -> Self {
            Self {
                program: OsString::from("secret-tool"),
            }
        }

        /// Use a specific executable path (tests use a fixture script).
        #[must_use]
        pub fn with_program(program: impl Into<OsString>) -> Self {
            Self {
                program: program.into(),
            }
        }

        fn run(&self, args: &[&OsStr], input: Option<&Secret>) -> Result<Output, String> {
            let mut command = Command::new(&self.program);
            command
                .args(args)
                .stdin(if input.is_some() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = command.spawn().map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    format!("`{}` is not installed", self.program.to_string_lossy())
                } else {
                    format!(
                        "`{}` failed to start: {error}",
                        self.program.to_string_lossy()
                    )
                }
            })?;
            if let Some(secret) = input
                && let Some(mut stdin) = child.stdin.take()
                && let Err(error) = stdin.write_all(secret.expose().as_bytes())
            {
                drop(stdin);
                let _ = child.wait();
                return Err(format!("cannot write credential to keyring: {error}"));
            }
            child
                .wait_with_output()
                .map_err(|error| format!("cannot wait for keyring command: {error}"))
        }
    }

    fn failure_reason(program: &SecretToolKeyring, output: &Output) -> String {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if stderr.is_empty() {
            format!(
                "`{}` exited with status {}",
                program.program.to_string_lossy(),
                output
                    .status
                    .code()
                    .map_or_else(|| "signal".to_owned(), |code| code.to_string())
            )
        } else {
            stderr
        }
    }

    pub(super) fn get(service: &str, account: &str) -> KeyringOutcome {
        with_linux_get(&SecretToolKeyring::new(), service, account)
    }

    pub(super) fn set(service: &str, account: &str, secret: &Secret) -> KeyringWriteOutcome {
        with_linux_set(&SecretToolKeyring::new(), service, account, secret)
    }

    pub(super) fn delete(service: &str, account: &str) -> KeyringDeleteOutcome {
        with_linux_delete(&SecretToolKeyring::new(), service, account)
    }

    pub(super) fn with_linux_get(
        keyring: &SecretToolKeyring,
        service: &str,
        account: &str,
    ) -> KeyringOutcome {
        let args: [&OsStr; 6] = [
            OsStr::new("lookup"),
            OsStr::new("service"),
            OsStr::new(service),
            OsStr::new("account"),
            OsStr::new(account),
            OsStr::new(""),
        ];
        let output = match keyring.run(&args[..5], None) {
            Ok(output) => output,
            Err(reason) => return KeyringOutcome::Unavailable { reason },
        };
        if output.status.success() {
            let Ok(mut text) = String::from_utf8(output.stdout) else {
                return KeyringOutcome::Unavailable {
                    reason: "secret-tool returned non-UTF-8 output".to_owned(),
                };
            };
            let secret = Secret::new(text.trim_end_matches(['\n', '\r']));
            text.zeroize();
            return KeyringOutcome::Found(secret);
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if output.status.code() == Some(1) && stderr.is_empty() {
            KeyringOutcome::Absent
        } else {
            KeyringOutcome::Unavailable {
                reason: failure_reason(keyring, &output),
            }
        }
    }

    pub(super) fn with_linux_set(
        keyring: &SecretToolKeyring,
        service: &str,
        account: &str,
        secret: &Secret,
    ) -> KeyringWriteOutcome {
        let args: [&OsStr; 8] = [
            OsStr::new("store"),
            OsStr::new("--label=Replen credential"),
            OsStr::new("service"),
            OsStr::new(service),
            OsStr::new("account"),
            OsStr::new(account),
            OsStr::new(""),
            OsStr::new(""),
        ];
        match keyring.run(&args[..6], Some(secret)) {
            Ok(output) if output.status.success() => KeyringWriteOutcome::Stored,
            Ok(output) => KeyringWriteOutcome::Unavailable {
                reason: failure_reason(keyring, &output),
            },
            Err(reason) => KeyringWriteOutcome::Unavailable { reason },
        }
    }

    pub(super) fn with_linux_delete(
        keyring: &SecretToolKeyring,
        service: &str,
        account: &str,
    ) -> KeyringDeleteOutcome {
        let args: [&OsStr; 6] = [
            OsStr::new("clear"),
            OsStr::new("service"),
            OsStr::new(service),
            OsStr::new("account"),
            OsStr::new(account),
            OsStr::new(""),
        ];
        let output = match keyring.run(&args[..5], None) {
            Ok(output) => output,
            Err(reason) => return KeyringDeleteOutcome::Unavailable { reason },
        };
        if output.status.success() {
            return KeyringDeleteOutcome::Removed;
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if output.status.code() == Some(1) && stderr.is_empty() {
            KeyringDeleteOutcome::Absent
        } else {
            KeyringDeleteOutcome::Unavailable {
                reason: failure_reason(keyring, &output),
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{OsStr, OsString};
    use std::io::Write as _;
    use std::process::{Command, Output, Stdio};

    use zeroize::Zeroize;

    use super::{KeyringDeleteOutcome, KeyringOutcome, KeyringWriteOutcome};
    use crate::replen_secrets::secret::Secret;

    /// macOS Keychain backed by the `security` command.
    ///
    /// Reads and deletes pass only service/account in argv. Writes use
    /// `security -i` with the command and credential on stdin.
    #[derive(Debug, Clone)]
    pub struct SecurityKeyring {
        program: OsString,
    }

    impl Default for SecurityKeyring {
        fn default() -> Self {
            Self::new()
        }
    }

    impl SecurityKeyring {
        /// Use the `security` command on `PATH`.
        #[must_use]
        pub fn new() -> Self {
            Self {
                program: OsString::from("security"),
            }
        }

        fn run(&self, args: &[&OsStr], input: Option<String>) -> Result<Output, String> {
            let mut command = Command::new(&self.program);
            command
                .args(args)
                .stdin(if input.is_some() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = command.spawn().map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    format!("`{}` is not installed", self.program.to_string_lossy())
                } else {
                    format!("cannot start `security`: {error}")
                }
            })?;
            if let Some(script) = input
                && let Some(mut stdin) = child.stdin.take()
                && let Err(error) = stdin.write_all(script.as_bytes())
            {
                drop(stdin);
                let _ = child.wait();
                return Err(format!("cannot write keychain command: {error}"));
            }
            child
                .wait_with_output()
                .map_err(|error| format!("cannot wait for keychain command: {error}"))
        }
    }

    fn escape(value: &str) -> String {
        value.replace('\\', "\\\\").replace('"', "\\\"")
    }

    pub(super) fn get(service: &str, account: &str) -> KeyringOutcome {
        let keyring = SecurityKeyring::new();
        let args: [&OsStr; 7] = [
            OsStr::new("find-generic-password"),
            OsStr::new("-s"),
            OsStr::new(service),
            OsStr::new("-a"),
            OsStr::new(account),
            OsStr::new("-w"),
            OsStr::new(""),
        ];
        let output = match keyring.run(&args[..6], None) {
            Ok(output) => output,
            Err(reason) => return KeyringOutcome::Unavailable { reason },
        };
        if output.status.success() {
            let Ok(mut text) = String::from_utf8(output.stdout) else {
                return KeyringOutcome::Unavailable {
                    reason: "security returned non-UTF-8 output".to_owned(),
                };
            };
            let secret = Secret::new(text.trim_end_matches(['\n', '\r']));
            text.zeroize();
            return KeyringOutcome::Found(secret);
        }
        if output.status.code() == Some(44) {
            KeyringOutcome::Absent
        } else {
            KeyringOutcome::Unavailable {
                reason: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            }
        }
    }

    pub(super) fn set(service: &str, account: &str, secret: &Secret) -> KeyringWriteOutcome {
        let keyring = SecurityKeyring::new();
        let mut script = format!(
            "add-generic-password -U -s \"{}\" -a \"{}\" -w \"{}\"\n",
            escape(service),
            escape(account),
            escape(secret.expose())
        );
        let args: [&OsStr; 1] = [OsStr::new("-i")];
        let outcome = match keyring.run(&args, Some(script.clone())) {
            Ok(output) if output.status.success() => KeyringWriteOutcome::Stored,
            Ok(output) => KeyringWriteOutcome::Unavailable {
                reason: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            },
            Err(reason) => KeyringWriteOutcome::Unavailable { reason },
        };
        script.zeroize();
        outcome
    }

    pub(super) fn delete(service: &str, account: &str) -> KeyringDeleteOutcome {
        let keyring = SecurityKeyring::new();
        let args: [&OsStr; 5] = [
            OsStr::new("delete-generic-password"),
            OsStr::new("-s"),
            OsStr::new(service),
            OsStr::new("-a"),
            OsStr::new(account),
        ];
        match keyring.run(&args, None) {
            Ok(output) if output.status.success() => KeyringDeleteOutcome::Removed,
            Ok(output) if output.status.code() == Some(44) => KeyringDeleteOutcome::Absent,
            Ok(output) => KeyringDeleteOutcome::Unavailable {
                reason: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            },
            Err(reason) => KeyringDeleteOutcome::Unavailable { reason },
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod platform {
    use super::{KeyringDeleteOutcome, KeyringOutcome, KeyringWriteOutcome};
    use crate::replen_secrets::secret::Secret;

    fn unavailable() -> String {
        "no OS keyring backend is available on this platform".to_owned()
    }

    pub(super) fn get(_service: &str, _account: &str) -> KeyringOutcome {
        KeyringOutcome::Unavailable {
            reason: unavailable(),
        }
    }

    pub(super) fn set(_service: &str, _account: &str, _secret: &Secret) -> KeyringWriteOutcome {
        KeyringWriteOutcome::Unavailable {
            reason: unavailable(),
        }
    }

    pub(super) fn delete(_service: &str, _account: &str) -> KeyringDeleteOutcome {
        KeyringDeleteOutcome::Unavailable {
            reason: unavailable(),
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::ffi::OsString;
    use std::io::Write as _;
    use std::process::{Command, Output, Stdio};

    use zeroize::Zeroize;

    use super::{KeyringDeleteOutcome, KeyringOutcome, KeyringWriteOutcome};
    use crate::replen_secrets::secret::Secret;

    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$source = @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class ReplenCred {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  public struct CREDENTIAL {
    public uint Flags; public uint Type; public string TargetName; public string Comment;
    public long LastWritten; public uint CredentialBlobSize; public IntPtr CredentialBlob;
    public uint Persist; public uint AttributeCount; public IntPtr Attributes;
    public string TargetAlias; public string UserName;
  }
  [DllImport("advapi32.dll", EntryPoint = "CredWriteW", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern bool CredWrite(ref CREDENTIAL credential, uint flags);
  [DllImport("advapi32.dll", EntryPoint = "CredReadW", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern bool CredRead(string target, uint kind, uint flags, out IntPtr credential);
  [DllImport("advapi32.dll", EntryPoint = "CredFree", SetLastError = true)]
  static extern void CredFree(IntPtr buffer);
  [DllImport("advapi32.dll", EntryPoint = "CredDeleteW", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern bool CredDelete(string target, uint kind, uint flags);
  public static bool Write(string target, string user, string password) {
    byte[] bytes = Encoding.Unicode.GetBytes(password);
    IntPtr blob = Marshal.AllocHGlobal(bytes.Length);
    try {
      Marshal.Copy(bytes, 0, blob, bytes.Length);
      CREDENTIAL c = new CREDENTIAL();
      c.Flags = 0; c.Type = 1; c.TargetName = target; c.Comment = "Replen credential";
      c.CredentialBlobSize = (uint)bytes.Length; c.CredentialBlob = blob;
      c.Persist = 2; c.UserName = user;
      return CredWrite(ref c, 0);
    } finally {
      Array.Clear(bytes, 0, bytes.Length);
      Marshal.FreeHGlobal(blob);
    }
  }
  public static string Read(string target) {
    IntPtr ptr;
    if (!CredRead(target, 1, 0, out ptr)) return null;
    try {
      CREDENTIAL c = Marshal.PtrToStructure<CREDENTIAL>(ptr);
      byte[] bytes = new byte[c.CredentialBlobSize];
      Marshal.Copy(c.CredentialBlob, bytes, 0, bytes.Length);
      string value = Encoding.Unicode.GetString(bytes);
      Array.Clear(bytes, 0, bytes.Length);
      return value;
    } finally { CredFree(ptr); }
  }
  public static int Delete(string target) {
    if (CredDelete(target, 1, 0)) return 1;
    return Marshal.GetLastWin32Error() == 1168 ? 0 : -1;
  }
}
"@
Add-Type -TypeDefinition $source -Language CSharp
$target = "Replen/" + $env:REPLEN_KEYRING_SERVICE + "/" + $env:REPLEN_KEYRING_ACCOUNT
switch ($env:REPLEN_KEYRING_ACTION) {
  "get" {
    $value = [ReplenCred]::Read($target)
    if ($null -ne $value) { [Console]::Out.Write($value); exit 0 }
    exit 1
  }
  "set" {
    $secret = [Console]::In.ReadToEnd().TrimEnd([char]10, [char]13)
    if ([ReplenCred]::Write($target, $env:REPLEN_KEYRING_ACCOUNT, $secret)) { exit 0 }
    exit 2
  }
  "delete" {
    $result = [ReplenCred]::Delete($target)
    if ($result -eq 1) { exit 0 }
    if ($result -eq 0) { exit 1 }
    exit 2
  }
}
exit 2
"#;

    #[derive(Debug, Clone)]
    struct WindowsKeyring {
        program: OsString,
    }

    impl WindowsKeyring {
        fn new() -> Self {
            Self {
                program: OsString::from("powershell"),
            }
        }

        fn run(
            &self,
            action: &str,
            service: &str,
            account: &str,
            input: Option<&Secret>,
        ) -> Result<Output, String> {
            let mut command = Command::new(&self.program);
            command
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                    SCRIPT,
                ])
                .env("REPLEN_KEYRING_ACTION", action)
                .env("REPLEN_KEYRING_SERVICE", service)
                .env("REPLEN_KEYRING_ACCOUNT", account)
                .stdin(if input.is_some() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = command
                .spawn()
                .map_err(|error| format!("cannot start powershell: {error}"))?;
            if let Some(secret) = input
                && let Some(mut stdin) = child.stdin.take()
                && let Err(error) = stdin.write_all(secret.expose().as_bytes())
            {
                drop(stdin);
                let _ = child.wait();
                return Err(format!("cannot write credential to keyring: {error}"));
            }
            child
                .wait_with_output()
                .map_err(|error| format!("cannot wait for powershell: {error}"))
        }
    }

    fn reason(&self_output: &Output) -> String {
        let stderr = String::from_utf8_lossy(&self_output.stderr)
            .trim()
            .to_owned();
        if stderr.is_empty() {
            "Windows Credential Manager command failed".to_owned()
        } else {
            stderr
        }
    }

    pub(super) fn get(service: &str, account: &str) -> KeyringOutcome {
        let keyring = WindowsKeyring::new();
        let output = match keyring.run("get", service, account, None) {
            Ok(output) => output,
            Err(reason) => return KeyringOutcome::Unavailable { reason },
        };
        match output.status.code() {
            Some(0) => {
                let Ok(mut text) = String::from_utf8(output.stdout) else {
                    return KeyringOutcome::Unavailable {
                        reason: "Credential Manager returned non-UTF-8 output".to_owned(),
                    };
                };
                let secret = Secret::new(text.trim_end_matches(['\n', '\r']));
                text.zeroize();
                KeyringOutcome::Found(secret)
            }
            Some(1) => KeyringOutcome::Absent,
            _ => KeyringOutcome::Unavailable {
                reason: reason(&output),
            },
        }
    }

    pub(super) fn set(service: &str, account: &str, secret: &Secret) -> KeyringWriteOutcome {
        let keyring = WindowsKeyring::new();
        match keyring.run("set", service, account, Some(secret)) {
            Ok(output) if output.status.success() => KeyringWriteOutcome::Stored,
            Ok(output) => KeyringWriteOutcome::Unavailable {
                reason: reason(&output),
            },
            Err(reason) => KeyringWriteOutcome::Unavailable { reason },
        }
    }

    pub(super) fn delete(service: &str, account: &str) -> KeyringDeleteOutcome {
        let keyring = WindowsKeyring::new();
        match keyring.run("delete", service, account, None) {
            Ok(output) if output.status.success() => KeyringDeleteOutcome::Removed,
            Ok(output) if output.status.code() == Some(1) => KeyringDeleteOutcome::Absent,
            Ok(output) => KeyringDeleteOutcome::Unavailable {
                reason: reason(&output),
            },
            Err(reason) => KeyringDeleteOutcome::Unavailable { reason },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_backend_reports_itself_unavailable() {
        let outcome = UnavailableKeyring.get("replen", "openai");
        match outcome {
            KeyringOutcome::Unavailable { reason } => {
                assert!(reason.contains("no keyring backend"), "{reason}");
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn memory_keyring_round_trips_and_clears_values() {
        let keyring = MemoryKeyring::new();
        assert!(keyring.is_empty());
        let secret = Secret::new("sk-memory-0123456789abcdef");
        assert_eq!(
            keyring.set("replen", "openai", &secret),
            KeyringWriteOutcome::Stored
        );
        assert_eq!(keyring.len(), 1);
        match keyring.get("replen", "openai") {
            KeyringOutcome::Found(found) => assert_eq!(found.expose(), secret.expose()),
            other => panic!("expected Found, got {other:?}"),
        }
        match keyring.get("replen", "absent") {
            KeyringOutcome::Absent => {}
            other => panic!("expected Absent, got {other:?}"),
        }
        assert_eq!(
            keyring.delete("replen", "openai"),
            KeyringDeleteOutcome::Removed
        );
        assert_eq!(
            keyring.delete("replen", "openai"),
            KeyringDeleteOutcome::Absent
        );
        assert!(keyring.is_empty());
        keyring.set("replen", "openai", &secret);
        keyring.clear();
        assert!(keyring.is_empty());
    }

    #[test]
    fn system_keyring_answers_without_panicking() {
        let keyring = SystemKeyring;
        let _ = keyring.get("replen", "replen-test-no-such-account");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn secret_tool_backend_keeps_the_secret_out_of_argv() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = crate::replen_testkit::TempDir::new("secret-tool-keyring")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "temp directory"));
        let state = dir.join("state");
        let argv_log = dir.join("argv.log");
        let script = dir.join("secret-tool");
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\ncase \"$1\" in\n  lookup) [ -f '{}' ] && cat '{}' && exit 0; exit 1 ;;\n  store) cat > '{}' ; exit 0 ;;\n  clear) rm -f '{}' ; exit 0 ;;\n  *) exit 2 ;;\nesac\n",
            argv_log.display(),
            state.display(),
            state.display(),
            state.display(),
            state.display(),
        );
        std::fs::write(&script, body)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "write fake secret-tool"));
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "chmod fake secret-tool"));
        let keyring = platform::SecretToolKeyring::with_program(&script);
        let canary = "sk-secret-tool-canary-0123456789abcdef";
        let secret = Secret::new(canary);
        assert_eq!(
            platform::with_linux_set(&keyring, "replen", "openai", &secret),
            KeyringWriteOutcome::Stored
        );
        match platform::with_linux_get(&keyring, "replen", "openai") {
            KeyringOutcome::Found(found) => assert_eq!(found.expose(), canary),
            other => panic!("expected Found, got {other:?}"),
        }
        assert_eq!(
            platform::with_linux_delete(&keyring, "replen", "openai"),
            KeyringDeleteOutcome::Removed
        );
        match platform::with_linux_get(&keyring, "replen", "openai") {
            KeyringOutcome::Absent | KeyringOutcome::Unavailable { .. } => {}
            KeyringOutcome::Found(_) => panic!("deleted credential still resolves"),
        }
        let logged = std::fs::read_to_string(&argv_log)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "argv log"));
        assert!(
            !logged.contains(canary),
            "secret leaked into argv: {logged}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn secret_tool_backend_maps_missing_store_and_error_to_distinct_outcomes() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = crate::replen_testkit::TempDir::new("secret-tool-unavailable")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "temp directory"));
        let missing = dir.join("missing-secret-tool");
        let keyring = platform::SecretToolKeyring::with_program(&missing);
        match platform::with_linux_get(&keyring, "replen", "openai") {
            KeyringOutcome::Unavailable { reason } => {
                assert!(reason.contains("not installed"), "{reason}");
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
        let failing = dir.join("failing-secret-tool");
        std::fs::write(
            &failing,
            "#!/bin/sh\necho 'The name is not activatable' >&2\nexit 1\n",
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "write failing script"));
        std::fs::set_permissions(&failing, std::fs::Permissions::from_mode(0o755))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "chmod failing script"));
        let keyring = platform::SecretToolKeyring::with_program(&failing);
        match platform::with_linux_get(&keyring, "replen", "openai") {
            KeyringOutcome::Unavailable { reason } => {
                assert!(reason.contains("not activatable"), "{reason}");
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }
}
