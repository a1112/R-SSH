use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use hmac::{Hmac, KeyInit, Mac};
use russh::keys::{
    Error,
    ssh_key::{Algorithm, PublicKey, known_hosts::HostPatterns},
};
use sha1::Sha1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RusshKnownHosts {
    path: PathBuf,
}

impl RusshKnownHosts {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn for_client(path: Option<&Path>) -> Option<Self> {
        path.map(Self::new)
            .or_else(|| std::env::home_dir().map(|home| Self::new(home.join(".ssh/known_hosts"))))
    }

    /// Checks all pins for an endpoint, including hashed names and revocations.
    ///
    /// # Errors
    ///
    /// Returns a key error for a changed or revoked key, or an I/O or format error.
    pub fn matches(&self, host: &str, port: u16, key: &PublicKey) -> Result<bool, Error> {
        let endpoint = endpoint(host, port)?;
        let Some(file) = self.open_existing()? else {
            return Ok(false);
        };
        file.lock_shared()?;
        check(BufReader::new(file), &endpoint, key)
    }

    pub(crate) fn pinned_key_types(
        &self,
        host: &str,
        port: u16,
    ) -> Result<HashSet<Algorithm>, Error> {
        let endpoint = endpoint(host, port)?;
        let mut types = HashSet::new();
        if !self.path.is_file() {
            return Ok(types);
        }
        if let Some(file) = self.open_existing()? {
            // Negotiation hints can be skipped while another process writes the file.
            file.try_lock_shared().map_err(io::Error::from)?;
            visit_matching_records(BufReader::new(file), &endpoint, |record| {
                if record.marker.is_none()
                    && let Ok(key) = russh::keys::parse_public_key_base64(record.encoded)
                {
                    let algorithm = key.algorithm();
                    if algorithm.as_str() == record.algorithm {
                        types.insert(algorithm);
                    }
                }
                Ok(())
            })?;
        }
        Ok(types)
    }

    fn open_existing(&self) -> Result<Option<File>, Error> {
        match File::open(&self.path) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Appends a new pin after rechecking the file under an exclusive lock.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid endpoint, conflicting pin or I/O failure.
    pub fn learn(&self, host: &str, port: u16, key: &PublicKey) -> Result<(), Error> {
        let endpoint = endpoint(host, port)?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut options = OpenOptions::new();
        options.read(true).append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&self.path)?;
        file.lock()?;
        if check(BufReader::new(&file), &endpoint, key)? {
            return Ok(());
        }
        let mut separator = "";
        if file.seek(SeekFrom::End(0))? > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                separator = "\n";
            }
        }
        // Key comments are free-form; only write the algorithm and key blob.
        let public = key.to_openssh()?;
        let mut fields = public.split_ascii_whitespace();
        let algorithm = fields.next().ok_or(Error::CouldNotReadKey)?;
        let data = fields.next().ok_or(Error::CouldNotReadKey)?;
        let entry = format!("{separator}{endpoint} {algorithm} {data}\n");
        file.write_all(entry.as_bytes())?;
        Ok(())
    }
}

fn endpoint(host: &str, port: u16) -> Result<String, Error> {
    if host.is_empty()
        || port == 0
        || host.starts_with(['@', '#'])
        || host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || ",|*!?".contains(c))
    {
        return Err(Error::InvalidParameters);
    }
    let host = host.to_ascii_lowercase();
    Ok(if port == 22 {
        host
    } else {
        format!("[{host}]:{port}")
    })
}

fn check(reader: impl BufRead, endpoint: &str, key: &PublicKey) -> Result<bool, Error> {
    let mut first_record = None;
    let mut trusted = false;
    let algorithm = key.algorithm();
    visit_matching_records(reader, endpoint, |record| {
        if record.marker != Some("@revoked") {
            first_record.get_or_insert(record.line);
        }
        if record.marker == Some("@cert-authority") || record.algorithm != algorithm.as_str() {
            return Ok(());
        }
        if russh::keys::parse_public_key_base64(record.encoded)?.key_data() == key.key_data() {
            if record.marker == Some("@revoked") {
                return Err(Error::KeyChanged { line: record.line });
            }
            trusted = true;
        }
        Ok(())
    })?;
    match (trusted, first_record) {
        (false, Some(line)) => Err(Error::KeyChanged { line }),
        _ => Ok(trusted),
    }
}

struct KnownHostRecord<'a> {
    line: usize,
    marker: Option<&'a str>,
    algorithm: &'a str,
    encoded: &'a str,
}

fn visit_matching_records(
    reader: impl BufRead,
    endpoint: &str,
    mut visit: impl FnMut(KnownHostRecord<'_>) -> Result<(), Error>,
) -> Result<(), Error> {
    for (index, line) in reader.split(b'\n').enumerate() {
        let line = line?;
        let text = String::from_utf8_lossy(&line);
        let mut fields = text.split_ascii_whitespace();
        let Some(first) = fields.next() else { continue };
        if first.starts_with('#') {
            continue;
        }
        let (marker, patterns) = if first.starts_with('@') {
            (Some(first), fields.next().unwrap_or(""))
        } else {
            (None, first)
        };
        if !matches_endpoint(patterns, endpoint)? {
            continue;
        }
        let algorithm = fields.next().ok_or(Error::CouldNotReadKey)?;
        let encoded = fields.next().ok_or(Error::CouldNotReadKey)?;
        if !matches!(marker, None | Some("@cert-authority" | "@revoked")) {
            return Err(Error::InvalidParameters);
        }
        visit(KnownHostRecord {
            line: index + 1,
            marker,
            algorithm,
            encoded,
        })?;
    }
    Ok(())
}

fn matches_endpoint(patterns: &str, endpoint: &str) -> Result<bool, Error> {
    if patterns.starts_with("|1|") {
        let HostPatterns::HashedName { salt, hash } = patterns.parse()? else {
            return Ok(false);
        };
        let mac = Hmac::<Sha1>::new_from_slice(&salt).map_err(|_| Error::InvalidParameters)?;
        return Ok(mac
            .chain_update(endpoint.as_bytes())
            .verify_slice(&hash)
            .is_ok());
    }
    let mut matched = false;
    for pattern in patterns.split(',') {
        let (negative, pattern) = pattern
            .strip_prefix('!')
            .map_or((false, pattern), |p| (true, p));
        if wildcard_match(pattern.as_bytes(), endpoint.as_bytes()) {
            if negative {
                return Ok(false);
            }
            matched = true;
        }
    }
    Ok(matched)
}

// OpenSSH host patterns have only '*' and '?' wildcards. In particular the
// square brackets in a non-default-port endpoint are literal characters.
fn wildcard_match(pattern: &[u8], name: &[u8]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star = None;
    let mut retry = 0;
    while n < name.len() {
        if pattern.get(p) == Some(&b'*') {
            p += 1;
            star = Some(p);
            retry = n;
        } else if pattern
            .get(p)
            .is_some_and(|c| *c == b'?' || c.eq_ignore_ascii_case(&name[n]))
        {
            p += 1;
            n += 1;
        } else if let Some(next) = star {
            retry += 1;
            n = retry;
            p = next;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}
