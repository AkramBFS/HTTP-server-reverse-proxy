use dotenvy::dotenv;
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::{env, fs};

const DEFAULT_CONFIG_PATH: &str = "gateway.toml";

#[derive(Clone, Debug)]
pub struct GatewayConfig {
    pub bind_host: String,
    pub bind_port: u16,
    pub routes: Vec<RouteConfig>,
    pub max_body_bytes: usize,
    pub request_timeout_secs: u64,
    pub retry: RetryConfig,
    pub tls: Option<TlsConfig>,
}

/// Inbound TLS termination settings. Either both `cert_path` and `key_path` are
/// set (with `self_signed = false`), or `self_signed = true` alone to generate
/// a throwaway localhost certificate at startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsConfig {
    pub cert_path: Option<PathBuf>,
    pub key_path: Option<PathBuf>,
    pub self_signed: bool,
}

impl GatewayConfig {
    /// Returns `"https"` when inbound TLS is configured, otherwise `"http"`.
    pub fn scheme(&self) -> &'static str {
        if self.tls.is_some() {
            "https"
        } else {
            "http"
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteConfig {
    pub path: String,
    pub target: String,
    pub strip_prefix: bool,
    pub preserve_host: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryConfig {
    pub attempts: usize,
    pub backoff_ms: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileGatewayConfig {
    server: Option<FileServerConfig>,
    limits: Option<FileLimitConfig>,
    retries: Option<FileRetryConfig>,
    routes: Vec<FileRouteConfig>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileServerConfig {
    host: Option<String>,
    port: Option<u16>,
    tls: Option<FileTlsConfig>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileTlsConfig {
    cert_path: Option<PathBuf>,
    key_path: Option<PathBuf>,
    #[serde(default)]
    self_signed: bool,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileLimitConfig {
    max_body_bytes: Option<usize>,
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileRetryConfig {
    attempts: Option<usize>,
    backoff_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRouteConfig {
    path: String,
    target: String,
    #[serde(default)]
    strip_prefix: bool,
    preserve_host: Option<bool>,
}

impl GatewayConfig {
    /// Loads gateway settings using this precedence order:
    /// 1. `GATEWAY_CONFIG` environment variable (explicit TOML file)
    /// 2. `gateway.toml` in the current working directory
    /// 3. Environment variables (`.env` + process environment)
    /// 4. Built-in defaults
    pub fn load() -> Result<Self, String> {
        let _ = dotenv().ok();

        if let Some(explicit_path) = env_non_empty("GATEWAY_CONFIG").map(PathBuf::from) {
            return Self::load_from_file(&explicit_path);
        }

        let default_path = PathBuf::from(DEFAULT_CONFIG_PATH);
        if default_path.exists() {
            return Self::load_from_file(&default_path);
        }

        Self::load_from_env()
    }

    fn load_from_file(config_path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(config_path).map_err(|e| {
            format!(
                "Failed to read gateway config file {}: {}",
                config_path.display(),
                e
            )
        })?;

        let base_dir = config_path.parent().filter(|p| !p.as_os_str().is_empty());
        Self::parse_toml(&raw, base_dir).map_err(|e| {
            format!(
                "Invalid gateway config file {}: {}",
                config_path.display(),
                e
            )
        })
    }

    /// Parses and validates a TOML gateway configuration string.
    /// Relative TLS file paths are resolved against `base_dir` when provided.
    pub fn parse_toml(raw: &str, base_dir: Option<&Path>) -> Result<Self, String> {
        let file_config = toml::from_str::<FileGatewayConfig>(raw)
            .map_err(|e| format!("TOML parse error: {e}"))?;

        let server = file_config.server.unwrap_or_default();
        let limits = file_config.limits.unwrap_or_default();
        let retries = file_config.retries.unwrap_or_default();

        let routes = file_config
            .routes
            .into_iter()
            .map(|route| {
                let target = normalize_target_url(&route.target);
                let preserve_host = route
                    .preserve_host
                    .unwrap_or_else(|| default_preserve_host(&target));
                RouteConfig {
                    path: normalize_route_path(&route.path),
                    target,
                    strip_prefix: route.strip_prefix,
                    preserve_host,
                }
            })
            .collect::<Vec<_>>();

        let tls = server.tls.map(|t| TlsConfig {
            cert_path: t.cert_path.map(|p| resolve_relative_path(p, base_dir)),
            key_path: t.key_path.map(|p| resolve_relative_path(p, base_dir)),
            self_signed: t.self_signed,
        });

        let config = Self {
            bind_host: server.host.unwrap_or_else(|| "127.0.0.1".to_string()),
            bind_port: server.port.unwrap_or(8080),
            routes,
            max_body_bytes: limits.max_body_bytes.unwrap_or(10_485_760),
            request_timeout_secs: limits.request_timeout_secs.unwrap_or(30),
            retry: RetryConfig {
                attempts: retries.attempts.unwrap_or(3),
                backoff_ms: retries.backoff_ms.unwrap_or(50),
            },
            tls,
        };

        config.validate()?;
        Ok(config)
    }

    fn load_from_env() -> Result<Self, String> {
        let bind_host = env::var("GATEWAY_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
        let bind_port = parse_env_or("GATEWAY_PORT", 8080u16)?;

        let django_backend_url =
            env::var("DJANGO_BACKEND_URL").unwrap_or_else(|_| "http://127.0.0.1:8000".to_string());
        let nextjs_frontend_url =
            env::var("NEXTJS_FRONTEND_URL").unwrap_or_else(|_| "http://127.0.0.1:3000".to_string());

        let api_prefix = env::var("API_PREFIX").unwrap_or_else(|_| "/api".to_string());
        let strip_api_prefix = parse_env_or("STRIP_API_PREFIX", true)?;

        let max_body_bytes = parse_env_or("MAX_BODY_BYTES", 10_485_760usize)?;
        let request_timeout_secs = parse_env_or("REQUEST_TIMEOUT_SECS", 30u64)?;
        let retry_attempts = parse_env_or("RETRY_ATTEMPTS", 3usize)?;
        let retry_backoff_ms = parse_env_or("RETRY_BACKOFF_MS", 50u64)?;

        let tls_cert_path = env_non_empty("TLS_CERT_PATH").map(PathBuf::from);
        let tls_key_path = env_non_empty("TLS_KEY_PATH").map(PathBuf::from);
        let tls_self_signed = parse_env_or("TLS_SELF_SIGNED", false)?;

        let tls = if tls_self_signed || tls_cert_path.is_some() || tls_key_path.is_some() {
            Some(TlsConfig {
                cert_path: tls_cert_path,
                key_path: tls_key_path,
                self_signed: tls_self_signed,
            })
        } else {
            None
        };

        let api_target = normalize_target_url(&django_backend_url);
        let frontend_target = normalize_target_url(&nextjs_frontend_url);

        let config = Self {
            bind_host,
            bind_port,
            routes: vec![
                RouteConfig {
                    path: normalize_route_path(&api_prefix),
                    preserve_host: default_preserve_host(&api_target),
                    target: api_target,
                    strip_prefix: strip_api_prefix,
                },
                RouteConfig {
                    path: "/".to_string(),
                    preserve_host: default_preserve_host(&frontend_target),
                    target: frontend_target,
                    strip_prefix: false,
                },
            ],
            max_body_bytes,
            request_timeout_secs,
            retry: RetryConfig {
                attempts: retry_attempts,
                backoff_ms: retry_backoff_ms,
            },
            tls,
        };

        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.bind_host.trim().is_empty() {
            return Err("Bind host must not be empty".to_string());
        }

        if self.routes.is_empty() {
            return Err("At least one route must be configured".to_string());
        }

        if self.max_body_bytes == 0 {
            return Err("max_body_bytes must be greater than 0".to_string());
        }

        if self.request_timeout_secs == 0 {
            return Err("request_timeout_secs must be greater than 0".to_string());
        }

        if self.retry.attempts == 0 {
            return Err("Retry attempts must be at least 1".to_string());
        }

        if let Some(tls) = &self.tls {
            match (&tls.cert_path, &tls.key_path, tls.self_signed) {
                (None, None, true) => {}
                (Some(cert), Some(key), false) => {
                    for path in [cert, key] {
                        if !path.exists() {
                            return Err(format!("TLS file '{}' does not exist", path.display()));
                        }
                    }
                }
                (Some(_), _, true) | (_, Some(_), true) => {
                    return Err(
                        "TLS cannot combine self_signed = true with cert_path or key_path"
                            .to_string(),
                    )
                }
                _ => {
                    return Err(
                        "TLS requires either both cert_path and key_path, or self_signed = true"
                            .to_string(),
                    )
                }
            }
        }

        let mut seen_paths = HashSet::new();
        for route in &self.routes {
            if !route.path.starts_with('/')
                || route
                    .path
                    .chars()
                    .any(|c| c == '?' || c == '#' || c.is_whitespace())
            {
                return Err(format!(
                    "Route path '{}' is invalid: must start with '/' and contain no query, fragment, or whitespace",
                    route.path
                ));
            }

            if !seen_paths.insert(route.path.as_str()) {
                return Err(format!("Duplicate route path '{}'", route.path));
            }

            if route.target.contains('#') {
                return Err(format!(
                    "Route target '{}' must not contain a URL fragment",
                    route.target
                ));
            }

            let uri = route.target.parse::<hyper::Uri>().map_err(|e| {
                format!("Route target '{}' is not a valid URI: {}", route.target, e)
            })?;

            match uri.scheme_str() {
                Some("http" | "https") => {}
                _ => {
                    return Err(format!(
                        "Route target '{}' must use http:// or https:// scheme",
                        route.target
                    ));
                }
            }

            if uri.authority().is_none() {
                return Err(format!(
                    "Route target '{}' must include a host",
                    route.target
                ));
            }

            if uri.query().is_some() {
                return Err(format!(
                    "Route target '{}' must not include a query string",
                    route.target
                ));
            }
        }

        Ok(())
    }
}

fn env_non_empty(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.trim().is_empty())
}

fn parse_env_or<T>(key: &str, default: T) -> Result<T, String>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    match env::var(key) {
        Ok(raw) => raw
            .parse::<T>()
            .map_err(|e| format!("Invalid {key} parameter ({raw}): {e}")),
        Err(_) => Ok(default),
    }
}

fn resolve_relative_path(path: PathBuf, base_dir: Option<&Path>) -> PathBuf {
    if path.is_relative() {
        if let Some(dir) = base_dir {
            return dir.join(path);
        }
    }
    path
}

fn normalize_route_path(path: &str) -> String {
    if path == "/" {
        return "/".to_string();
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() && path.starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn normalize_target_url(target: &str) -> String {
    target.trim_end_matches('/').to_string()
}

fn default_preserve_host(target: &str) -> bool {
    !target
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_toml_with_defaults_and_normalizes_paths() {
        let toml = r#"
            [[routes]]
            path = "/api/"
            target = "http://127.0.0.1:8000/"
            strip_prefix = true
        "#;

        let cfg = GatewayConfig::parse_toml(toml, None).unwrap();
        assert_eq!(cfg.bind_host, "127.0.0.1");
        assert_eq!(cfg.bind_port, 8080);
        assert_eq!(cfg.max_body_bytes, 10_485_760);
        assert_eq!(cfg.request_timeout_secs, 30);
        assert_eq!(cfg.retry.attempts, 3);
        assert_eq!(cfg.retry.backoff_ms, 50);
        assert_eq!(cfg.scheme(), "http");
        assert_eq!(cfg.routes[0].path, "/api");
        assert_eq!(cfg.routes[0].target, "http://127.0.0.1:8000");
        assert!(cfg.routes[0].preserve_host);
    }

    #[test]
    fn defaults_preserve_host_by_scheme_and_allows_explicit_override() {
        let toml = r#"
            [[routes]]
            path = "/http-default"
            target = "http://127.0.0.1:3000"

            [[routes]]
            path = "/http-rewrite"
            target = "http://127.0.0.1:8000"
            preserve_host = false

            [[routes]]
            path = "/https-default"
            target = "https://api.example.com"

            [[routes]]
            path = "/https-preserve"
            target = "https://internal.example.com"
            preserve_host = true
        "#;

        let cfg = GatewayConfig::parse_toml(toml, None).unwrap();
        assert!(cfg.routes[0].preserve_host);
        assert!(!cfg.routes[1].preserve_host);
        assert!(!cfg.routes[2].preserve_host);
        assert!(cfg.routes[3].preserve_host);
    }

    #[test]
    fn rejects_unknown_toml_fields() {
        let toml = r#"
            [[routes]]
            name = "typo"
            path = "/"
            target = "http://127.0.0.1:8000"
        "#;

        assert!(GatewayConfig::parse_toml(toml, None).is_err());
    }

    #[test]
    fn rejects_duplicate_routes_zero_limits_and_bad_schemes() {
        let dup = r#"
            [[routes]]
            path = "/api"
            target = "http://127.0.0.1:8000"
            [[routes]]
            path = "/api/"
            target = "http://127.0.0.1:8001"
        "#;
        assert!(GatewayConfig::parse_toml(dup, None).is_err());

        let zero_body = r#"
            [limits]
            max_body_bytes = 0
            [[routes]]
            path = "/"
            target = "http://127.0.0.1:8000"
        "#;
        assert!(GatewayConfig::parse_toml(zero_body, None).is_err());

        let zero_timeout = r#"
            [limits]
            request_timeout_secs = 0
            [[routes]]
            path = "/"
            target = "http://127.0.0.1:8000"
        "#;
        assert!(GatewayConfig::parse_toml(zero_timeout, None).is_err());

        let ftp_target = r#"
            [[routes]]
            path = "/"
            target = "ftp://127.0.0.1:21"
        "#;
        assert!(GatewayConfig::parse_toml(ftp_target, None).is_err());
    }

    #[test]
    fn validates_tls_exclusivity_and_self_signed() {
        let self_signed = r#"
            [server.tls]
            self_signed = true
            [[routes]]
            path = "/"
            target = "https://example.com"
        "#;
        let cfg = GatewayConfig::parse_toml(self_signed, None).unwrap();
        assert_eq!(cfg.scheme(), "https");

        let ambiguous = r#"
            [server.tls]
            self_signed = true
            cert_path = "a.pem"
            key_path = "b.pem"
            [[routes]]
            path = "/"
            target = "http://127.0.0.1:8000"
        "#;
        assert!(GatewayConfig::parse_toml(ambiguous, None).is_err());
    }
}
