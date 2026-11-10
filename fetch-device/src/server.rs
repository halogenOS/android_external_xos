// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The repositories of an organisation on a Forgejo server, read through its REST API.
//!
//! Endpoints, the `x-total-count` header and the `token` form of the `Authorization` header are
//! described at <https://forgejo.org/docs/latest/user/api-usage/> (sections "Pagination" and
//! "More on the Authorization: header") and in the `/swagger.v1.json` of the server, both checked
//! on 2026-11-11 against Forgejo 17.0.1.

use std::collections::BTreeSet;
use std::env;
use std::fmt;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use ureq::Body;
use ureq::http::{Response, StatusCode, Uri, uri::Scheme};

/// Same variable, default and longest value as in `xostools-ng/xos_common.py`, so that every
/// tool of the tree waits equally long for the server.
const TIMEOUT_VARIABLE: &str = "XOS_FORGEJO_TIMEOUT";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const LONGEST_TIMEOUT: Duration = Duration::from_mins(10);

/// The token is read as `xostools-ng/xos_common.py` reads it: from this variable, else from
/// this file below the home directory.
pub const TOKEN_VARIABLE: &str = "XOS_FORGEJO_TOKEN";
const TOKEN_FILE: &str = ".creds/xos_forgejo_token";

const TOTAL_COUNT_HEADER: &str = "x-total-count";

/// Whether requests carry a token, which decides whether private repositories are visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Anonymous,
    Token,
}

/// What the server has of a repository on one branch.
pub enum BranchLookup {
    Found,
    BranchMissing,
    RepositoryMissing,
}

/// An organisation on a Forgejo server.
pub struct Forgejo {
    agent: ureq::Agent,
    server: String,
    organisation: String,
    token: Option<String>,
}

#[derive(Deserialize)]
struct ApiSettings {
    max_response_items: u32,
}

#[derive(Deserialize)]
struct RepositoryEntry {
    name: String,
}

/// Why the client for the server could not be set up.
#[derive(Debug)]
pub enum ServerSetupError {
    FetchUrl(String),
    Timeout(String),
    ReadToken { file: PathBuf, source: io::Error },
    TokenOverPlainText(String),
}

impl fmt::Display for ServerSetupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FetchUrl(url) => write!(
                formatter,
                "The fetch address {url} of the server remote is not an organisation address like \
                 https://example.org/organisation. Fix the remote in the manifest."
            ),
            Self::Timeout(value) => write!(
                formatter,
                "{TIMEOUT_VARIABLE} is {value:?}, which is not a positive number of seconds. Set it \
                 to one, or unset it for {} seconds.",
                DEFAULT_TIMEOUT.as_secs()
            ),
            Self::ReadToken { file, source } => write!(
                formatter,
                "The token file {} could not be read ({source}). Make it readable, or set \
                 {TOKEN_VARIABLE}.",
                file.display()
            ),
            Self::TokenOverPlainText(url) => write!(
                formatter,
                "The server remote fetches from {url} without https, so the Forgejo token would be \
                 sent unencrypted. Use an https address for the remote, or remove the token."
            ),
        }
    }
}

impl std::error::Error for ServerSetupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ReadToken { source, .. } => Some(source),
            Self::FetchUrl(_) | Self::Timeout(_) | Self::TokenOverPlainText(_) => None,
        }
    }
}

/// Why a request to the server failed.
#[derive(Debug)]
pub enum ServerError {
    Request { url: String, source: ureq::Error },
    Status { url: String, status: StatusCode },
    Body { url: String, source: ureq::Error },
}

impl fmt::Display for ServerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request { url, source } => write!(
                formatter,
                "The request to {url} failed ({source}). Check that the server can be reached and \
                 run fetch-device again."
            ),
            Self::Status { url, status } => write!(
                formatter,
                "The server answered {url} with {status}. Check that the server works and run \
                 fetch-device again."
            ),
            Self::Body { url, source } => write!(
                formatter,
                "The answer of the server to {url} could not be read ({source}). Check that the \
                 server works and run fetch-device again."
            ),
        }
    }
}

impl std::error::Error for ServerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Request { source, .. } | Self::Body { source, .. } => Some(source),
            Self::Status { .. } => None,
        }
    }
}

impl Forgejo {
    /// Sets up the client for the organisation that a manifest remote fetches from at
    /// `fetch_url`, such as `https://example.org/organisation`.
    pub fn new(fetch_url: &str) -> Result<Self, ServerSetupError> {
        let invalid = || ServerSetupError::FetchUrl(fetch_url.to_owned());
        let uri: Uri = fetch_url.parse().map_err(|_| invalid())?;
        let (Some(scheme), Some(authority)) = (uri.scheme(), uri.authority()) else {
            return Err(invalid());
        };
        let organisation = uri.path().trim_matches('/');
        if organisation.is_empty() || organisation.contains('/') {
            return Err(invalid());
        }
        let token = read_token()?;
        if token.is_some() && *scheme != Scheme::HTTPS {
            return Err(ServerSetupError::TokenOverPlainText(fetch_url.to_owned()));
        }
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(read_timeout()?))
            .build()
            .into();
        Ok(Self {
            agent,
            server: format!("{scheme}://{authority}"),
            organisation: organisation.to_owned(),
            token,
        })
    }

    pub fn location(&self) -> String {
        format!("{}/{}", self.server, self.organisation)
    }

    pub fn access(&self) -> Access {
        match self.token {
            Some(_) => Access::Token,
            None => Access::Anonymous,
        }
    }

    /// Lists the names of every repository of the organisation that the client can see.
    pub fn list_repository_names(&self) -> Result<BTreeSet<String>, ServerError> {
        let settings: ApiSettings = self.get_json(&self.api_url(&["settings", "api"]), &[])?;
        let limit = settings.max_response_items.to_string();
        let url = self.api_url(&["orgs", &self.organisation, "repos"]);
        let mut names = BTreeSet::new();
        for page in 1u32.. {
            let response = self.get_page(&url, &page.to_string(), &limit)?;
            let total: Option<usize> = response
                .headers()
                .get(TOTAL_COUNT_HEADER)
                .and_then(|value| value.to_str().ok()?.parse().ok());
            let entries: Vec<RepositoryEntry> = read_json(&url, response)?;
            let known = names.len();
            names.extend(entries.into_iter().map(|entry| entry.name));
            // A page without a new name ends the list too, for a proxy that ignores the page.
            if names.len() == known || total.is_some_and(|total| names.len() >= total) {
                break;
            }
        }
        Ok(names)
    }

    pub fn find_branch(&self, repository: &str, branch: &str) -> Result<BranchLookup, ServerError> {
        let mut branch_path = vec!["repos", &self.organisation, repository, "branches"];
        branch_path.extend(branch.split('/'));
        if self.get(&self.api_url(&branch_path), &[])?.is_some() {
            return Ok(BranchLookup::Found);
        }
        let repository_url = self.api_url(&["repos", &self.organisation, repository]);
        Ok(match self.get(&repository_url, &[])? {
            Some(_) => BranchLookup::BranchMissing,
            None => BranchLookup::RepositoryMissing,
        })
    }

    /// Reads a file at the top of a repository on a branch, or returns `None` when the branch
    /// does not contain it.
    pub fn read_file(
        &self,
        repository: &str,
        branch: &str,
        file: &str,
    ) -> Result<Option<String>, ServerError> {
        let url = self.api_url(&["repos", &self.organisation, repository, "raw", file]);
        self.get(&url, &[("ref", branch)])?
            .map(|mut response| {
                response
                    .body_mut()
                    .read_to_string()
                    .map_err(|source| ServerError::Body {
                        url: url.clone(),
                        source,
                    })
            })
            .transpose()
    }

    /// Builds the address of an API endpoint from its path segments, each encoded on its own.
    fn api_url(&self, segments: &[&str]) -> String {
        segments
            .iter()
            .fold(format!("{}/api/v1", self.server), |url, segment| {
                format!("{url}/{}", utf8_percent_encode(segment, NON_ALPHANUMERIC))
            })
    }

    fn get_page(&self, url: &str, page: &str, limit: &str) -> Result<Response<Body>, ServerError> {
        self.get(url, &[("page", page), ("limit", limit)])?
            .ok_or_else(|| not_found(url))
    }

    fn get_json<T: DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
    ) -> Result<T, ServerError> {
        let response = self.get(url, query)?.ok_or_else(|| not_found(url))?;
        read_json(url, response)
    }

    /// Sends a GET request, and returns `None` when the server does not have the resource at
    /// `url`.
    fn get(
        &self,
        url: &str,
        query: &[(&str, &str)],
    ) -> Result<Option<Response<Body>>, ServerError> {
        let mut request = self.agent.get(url).query_pairs(query.iter().copied());
        if let Some(token) = &self.token {
            request = request.header("Authorization", format!("token {token}"));
        }
        let response = request.call().map_err(|source| ServerError::Request {
            url: url.to_owned(),
            source,
        })?;
        match response.status() {
            status if status.is_success() => Ok(Some(response)),
            StatusCode::NOT_FOUND => Ok(None),
            status => Err(ServerError::Status {
                url: url.to_owned(),
                status,
            }),
        }
    }
}

fn not_found(url: &str) -> ServerError {
    ServerError::Status {
        url: url.to_owned(),
        status: StatusCode::NOT_FOUND,
    }
}

fn read_json<T: DeserializeOwned>(
    url: &str,
    mut response: Response<Body>,
) -> Result<T, ServerError> {
    response
        .body_mut()
        .read_json()
        .map_err(|source| ServerError::Body {
            url: url.to_owned(),
            source,
        })
}

fn read_timeout() -> Result<Duration, ServerSetupError> {
    let value = match env::var(TIMEOUT_VARIABLE) {
        Err(env::VarError::NotPresent) => return Ok(DEFAULT_TIMEOUT),
        Err(env::VarError::NotUnicode(value)) => value.to_string_lossy().into_owned(),
        Ok(value) => value,
    };
    value
        .parse()
        .ok()
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .filter(|timeout| !timeout.is_zero())
        .map(|timeout| timeout.min(LONGEST_TIMEOUT))
        .ok_or(ServerSetupError::Timeout(value))
}

fn read_token() -> Result<Option<String>, ServerSetupError> {
    if let Some(token) = env::var(TOKEN_VARIABLE)
        .ok()
        .filter(|token| !token.trim().is_empty())
    {
        return Ok(Some(token.trim().to_owned()));
    }
    let Some(home) = env::var_os("HOME") else {
        return Ok(None);
    };
    let file = PathBuf::from(home).join(TOKEN_FILE);
    match fs::read_to_string(&file) {
        Ok(text) => Ok(Some(text.trim().to_owned()).filter(|token| !token.is_empty())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ServerSetupError::ReadToken { file, source }),
    }
}
