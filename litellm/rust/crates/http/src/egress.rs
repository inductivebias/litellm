//! The restricted gateway's closed outbound HTTP policy. No runtime setting expands it.

use crate::{Error, error::Repr};
use reqwest::{Method, Request};

// Disabled endpoints are documentation markers, never replacement request destinations.
pub const DISABLED_ENDPOINT: &str = "https://disabled.invalid/opencode-policy";

// One table drives both enforcement and the read-only audit output.
const EXACT_OPERATIONS: &[(&str, &str, &str, &str)] = &[
    ("https", "api.openai.com", "POST", "/v1/chat/completions"),
    ("https", "api.openai.com", "POST", "/v1/responses"),
    ("https", "api.openai.com", "GET", "/v1/models"),
    ("https", "api.anthropic.com", "POST", "/v1/messages"),
    (
        "https",
        "api.anthropic.com",
        "POST",
        "/v1/messages/count_tokens",
    ),
    ("https", "api.anthropic.com", "GET", "/v1/models"),
    ("https", "oauth2.googleapis.com", "POST", "/token"),
    ("https", "sts.googleapis.com", "POST", "/v1/token"),
    ("https", "www.googleapis.com", "GET", "/oauth2/v3/certs"),
    ("https", "www.googleapis.com", "GET", "/oauth2/v1/certs"),
    ("https", "www.gstatic.com", "GET", "/iap/verify/public_key"),
    (
        "http",
        "metadata.google.internal",
        "GET",
        "/computeMetadata/v1/instance/service-accounts/default/token",
    ),
    (
        "http",
        "metadata.google.internal",
        "GET",
        "/computeMetadata/v1/instance/service-accounts/default/identity",
    ),
    (
        "http",
        "metadata.google.internal",
        "GET",
        "/computeMetadata/v1/project/project-id",
    ),
];
const SECRET_HOST: &str = "secretmanager.googleapis.com";

pub const BEDROCK_REGIONS: &[&str] = &[
    "us-east-1",
    "us-east-2",
    "us-west-2",
    "ap-south-1",
    "ap-south-2",
    "ap-northeast-1",
    "ap-northeast-2",
    "ap-northeast-3",
    "ap-southeast-1",
    "ap-southeast-2",
    "ca-central-1",
    "eu-central-1",
    "eu-central-2",
    "eu-west-1",
    "eu-west-2",
    "eu-west-3",
    "eu-south-1",
    "eu-south-2",
    "eu-north-1",
    "sa-east-1",
];
const BEDROCK_OPERATIONS: &[&str] = &["invoke", "invoke-with-response-stream"];
const BEDROCK_MODEL_PREFIXES: &[&str] = &[
    "anthropic.claude-",
    "us.anthropic.claude-",
    "eu.anthropic.claude-",
    "apac.anthropic.claude-",
    "global.anthropic.claude-",
];

pub fn bedrock_model_allowed(model: &str) -> bool {
    model.len() <= 256
        && BEDROCK_MODEL_PREFIXES.iter().any(|prefix| {
            model
                .strip_prefix(prefix)
                .is_some_and(|suffix| !suffix.is_empty())
        })
        && model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':'))
}

fn bedrock_host(host: &str) -> bool {
    host.strip_prefix("bedrock-runtime.")
        .and_then(|rest| rest.strip_suffix(".amazonaws.com"))
        .is_some_and(|region| BEDROCK_REGIONS.contains(&region))
}

fn bedrock_path(path: &str) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    matches!(parts.as_slice(), ["", "model", model, operation]
        if BEDROCK_OPERATIONS.contains(operation)
            && percent_encoding::percent_decode_str(model).decode_utf8()
                .is_ok_and(|model| bedrock_model_allowed(&model)))
}

/// Read-only audit output. Placeholders are never routing targets.
pub fn manifest() -> serde_json::Value {
    let operations: Vec<_> = EXACT_OPERATIONS.iter().map(|(scheme, host, method, path)|
        serde_json::json!({"scheme": scheme, "host": host, "method": method, "path": path})).collect();
    serde_json::json!({
        "policy": "opencode-restricted-v2",
        "default": "deny",
        "providers": ["openai", "anthropic", "bedrock"],
        "gemini": "disabled",
        "bedrock": {
            "scheme": "https", "host": "bedrock-runtime.{region}.amazonaws.com",
            "regions": BEDROCK_REGIONS, "method": "POST",
            "path": "/model/{model}/{operation}", "operations": BEDROCK_OPERATIONS,
            "model_prefixes": BEDROCK_MODEL_PREFIXES,
            "authentication": ["bearer_token", "explicit_aws_keys"],
            "credential_discovery": "disabled"
        },
        "exact_operations": operations,
        "secret_access": {"scheme": "https", "host": SECRET_HOST, "method": "GET",
            "path": "/v1/projects/{project}/secrets/{secret}/versions/{version}:access"},
        "ports": {"https": 443, "metadata_http": 80},
        "redirects": "disabled",
        "custom_urls": "disabled",
        "proxies": "disabled",
        "tls_roots": "compiled_webpki_roots",
        "environment_ca_files": "ignored",
        "fallbacks_and_aliases": "disabled",
        "external_integrations": "disabled",
        "disabled_marker": DISABLED_ENDPOINT,
        "disabled_integrations": {
            "providers": "https://disabled.invalid/providers",
            "python_forwarding": "https://disabled.invalid/python-forwarding",
            "model_catalog": "https://disabled.invalid/model-catalog",
            "license": "https://disabled.invalid/license",
            "s3_logging": "https://disabled.invalid/s3-log",
            "aws_federation": "https://disabled.invalid/aws-auth"
        }
    })
}

pub fn check(request: &Request) -> Result<(), Error> {
    let url = request.url();
    let host = url.host_str().unwrap_or_default();
    let scheme = url.scheme();
    let path = url.path();
    let method = request.method();
    let plain = url.username().is_empty() && url.password().is_none() && url.fragment().is_none();
    let port = match scheme {
        "https" => Some(443),
        "http" => Some(80),
        _ => None,
    };
    let exact = EXACT_OPERATIONS.contains(&(scheme, host, method.as_str(), path));
    let secret =
        scheme == "https" && host == SECRET_HOST && method == Method::GET && secret_version(path);
    let bedrock =
        scheme == "https" && bedrock_host(host) && method == Method::POST && bedrock_path(path);
    let query = !(bedrock || matches!(host, "api.openai.com" | "api.anthropic.com"))
        || url.query().is_none();
    // SigV4 may explicitly supply Host; it must exactly match the approved URL authority.
    let host_header = !request.headers().contains_key(http::header::HOST)
        || (bedrock
            && request.headers().get_all(http::header::HOST).iter().count() == 1
            && request.headers()[http::header::HOST].as_bytes() == host.as_bytes());
    if plain
        && query
        && port.is_some()
        && url.port_or_known_default() == port
        && host_header
        && (exact || secret || bedrock)
    {
        return Ok(());
    }
    Err(Repr::RestrictedEgress.into())
}

fn secret_version(path: &str) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    matches!(parts.as_slice(), ["", "v1", "projects", project, "secrets", secret, "versions", version]
        if resource_id(project) && resource_id(secret)
            && version.strip_suffix(":access").is_some_and(resource_id))
}

fn resource_id(segment: &str) -> bool {
    let decoded = percent_encoding::percent_decode_str(segment).collect::<Vec<_>>();
    !decoded.is_empty()
        && decoded
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::openai("POST", "https://api.openai.com/v1/chat/completions", true)]
    #[case::claude("POST", "https://api.anthropic.com/v1/messages", true)]
    #[case::google_token("POST", "https://oauth2.googleapis.com/token", true)]
    #[case::secret(
        "GET",
        "https://secretmanager.googleapis.com/v1/projects/project/secrets/key/versions/latest:access",
        true
    )]
    #[case::encoded_secret(
        "GET",
        "https://secretmanager.googleapis.com/v1/projects/my%2Dproject/secrets/my%5Fkey/versions/latest:access",
        true
    )]
    #[case::encoded_path_separator(
        "GET",
        "https://secretmanager.googleapis.com/v1/projects/my%2Fproject/secrets/key/versions/latest:access",
        false
    )]
    #[case::double_encoded_path(
        "GET",
        "https://secretmanager.googleapis.com/v1/projects/my%252Fproject/secrets/key/versions/latest:access",
        false
    )]
    #[case::secret_write(
        "POST",
        "https://secretmanager.googleapis.com/v1/projects/project/secrets/key/versions/latest:access",
        false
    )]
    #[case::gemini(
        "POST",
        "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
        false
    )]
    #[case::vertex("POST", "https://aiplatform.googleapis.com/v1/models", false)]
    #[case::other_provider(
        "POST",
        "https://unapproved-provider.invalid/v1/chat/completions",
        false
    )]
    #[case::lookalike(
        "POST",
        "https://api.openai.com.disabled.invalid/v1/chat/completions",
        false
    )]
    #[case::userinfo(
        "POST",
        "https://api.openai.com@disabled.invalid/v1/chat/completions",
        false
    )]
    #[case::embedded_credentials("POST", "https://user@api.openai.com/v1/chat/completions", false)]
    #[case::plain_http("POST", "http://api.openai.com/v1/chat/completions", false)]
    #[case::alternate_port("POST", "https://api.openai.com:8443/v1/chat/completions", false)]
    #[case::direct_ip("POST", "https://127.0.0.1/v1/chat/completions", false)]
    #[case::ipv6("POST", "https://[::1]/v1/chat/completions", false)]
    #[case::unapproved_path("POST", "https://api.openai.com/v1/files", false)]
    #[case::query(
        "POST",
        "https://api.anthropic.com/v1/messages?target=elsewhere",
        false
    )]
    #[case::fragment("POST", "https://api.anthropic.com/v1/messages#target", false)]
    #[case::dummy("GET", DISABLED_ENDPOINT, false)]
    #[case::metadata(
        "GET",
        "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token",
        true
    )]
    #[case::metadata_other_path(
        "GET",
        "http://metadata.google.internal/computeMetadata/v1/instance/attributes/",
        false
    )]
    fn only_approved_operations_are_allowed(
        #[case] method: &str,
        #[case] url: &str,
        #[case] allowed: bool,
    ) {
        let request = Request::new(method.parse().unwrap(), url.parse().unwrap());
        assert_eq!(check(&request).is_ok(), allowed);
    }

    #[rstest]
    fn a_host_header_cannot_change_the_destination() {
        let mut request = Request::new(
            Method::POST,
            "https://api.openai.com/v1/responses".parse().unwrap(),
        );
        request
            .headers_mut()
            .insert(http::header::HOST, "disabled.invalid".parse().unwrap());
        let error = check(&request).unwrap_err();
        assert!(error.is_request());
        assert!(!error.may_have_reached_provider());
    }

    #[rstest]
    #[case::invoke(
        "bedrock-runtime.us-east-1.amazonaws.com",
        "/model/us.anthropic.claude-sonnet-4-6/invoke",
        true
    )]
    #[case::stream(
        "bedrock-runtime.eu-west-1.amazonaws.com",
        "/model/eu.anthropic.claude-sonnet-4-6/invoke-with-response-stream",
        true
    )]
    #[case::version(
        "bedrock-runtime.us-west-2.amazonaws.com",
        "/model/anthropic.claude-3-haiku-20240307-v1%3A0/invoke",
        true
    )]
    #[case::global_profile(
        "bedrock-runtime.us-east-1.amazonaws.com",
        "/model/global.anthropic.claude-sonnet-4-6/invoke",
        true
    )]
    #[case::other_model(
        "bedrock-runtime.us-east-1.amazonaws.com",
        "/model/amazon.nova-pro-v1:0/invoke",
        false
    )]
    #[case::control_plane(
        "bedrock.us-east-1.amazonaws.com",
        "/model/us.anthropic.claude-sonnet-4-6/invoke",
        false
    )]
    #[case::mantle("bedrock-mantle.us-east-1.amazonaws.com", "/v1/messages", false)]
    #[case::unapproved_region(
        "bedrock-runtime.unapproved-1.amazonaws.com",
        "/model/us.anthropic.claude-sonnet-4-6/invoke",
        false
    )]
    #[case::lookalike(
        "bedrock-runtime.us-east-1.amazonaws.com.disabled.invalid",
        "/model/us.anthropic.claude-sonnet-4-6/invoke",
        false
    )]
    #[case::sts("sts.us-east-1.amazonaws.com", "/", false)]
    #[case::s3("s3.us-east-1.amazonaws.com", "/", false)]
    #[case::other_operation(
        "bedrock-runtime.us-east-1.amazonaws.com",
        "/model/us.anthropic.claude-sonnet-4-6/converse",
        false
    )]
    #[case::encoded_separator(
        "bedrock-runtime.us-east-1.amazonaws.com",
        "/model/us.anthropic.claude-foo%2Fbar/invoke",
        false
    )]
    #[case::double_encoding(
        "bedrock-runtime.us-east-1.amazonaws.com",
        "/model/us.anthropic.claude-foo%253A0/invoke",
        false
    )]
    #[case::arn(
        "bedrock-runtime.us-east-1.amazonaws.com",
        "/model/arn%3Aaws%3Abedrock%3Aus-east-1%3A000000000000%3Ainference-profile%2Fcustom/invoke",
        false
    )]
    #[case::query(
        "bedrock-runtime.us-east-1.amazonaws.com",
        "/model/us.anthropic.claude-sonnet-4-6/invoke?target=elsewhere",
        false
    )]
    fn bedrock_is_limited_to_claude_runtime_calls(
        #[case] host: &str,
        #[case] path: &str,
        #[case] allowed: bool,
    ) {
        let request = Request::new(
            Method::POST,
            format!("https://{host}{path}").parse().unwrap(),
        );
        assert_eq!(check(&request).is_ok(), allowed);
    }

    #[rstest]
    #[case::signed_host("bedrock-runtime.us-east-1.amazonaws.com", false, true)]
    #[case::wrong_host("disabled.invalid", false, false)]
    #[case::duplicate("bedrock-runtime.us-east-1.amazonaws.com", true, false)]
    fn bedrock_signing_cannot_override_the_host(
        #[case] host: &str,
        #[case] duplicate: bool,
        #[case] allowed: bool,
    ) {
        let mut request = Request::new(Method::POST,
            "https://bedrock-runtime.us-east-1.amazonaws.com/model/us.anthropic.claude-sonnet-4-6/invoke".parse().unwrap());
        request
            .headers_mut()
            .insert(http::header::HOST, host.parse().unwrap());
        if duplicate {
            request
                .headers_mut()
                .append(http::header::HOST, "disabled.invalid".parse().unwrap());
        }
        assert_eq!(check(&request).is_ok(), allowed);
    }
}
