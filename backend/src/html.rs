//! Full HTML is served only by an authenticated management GET. The document
//! executes with an opaque origin in a separate browser tab, never in the
//! management iframe (and never with its bridge). The downloaded file is raw
//! model output, not an executable preview inside the administrator interface.
use super::{ApiResult, App, JSON, api_error, history};
use gateway_plugin_sdk::{
    call::{
        management::{ManagementRequest, ManagementResponse},
        middleware::MiddlewareHeader,
    },
    client::{TypedCall, TypedReply},
};
use serde_json::{Value, json};

pub const HTML: &str = "text/html; charset=utf-8";
const LIMIT: usize = 256 * 1024;
const CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' blob:; style-src 'unsafe-inline' blob:; img-src data: blob:; font-src data: blob:; media-src data: blob:; connect-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn header(name: &str, value: &str) -> MiddlewareHeader {
    MiddlewareHeader {
        name: name.into(),
        value: value.as_bytes().to_vec(),
    }
}

// Source sometimes includes Markdown fences despite the request for HTML.
// Remove just a complete outer code fence; do not rewrite the actual document.
pub fn unpack(raw: &str) -> &str {
    let source = raw.trim();
    if source.starts_with('<') {
        return raw;
    }
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        let label = line.trim();
        if matches!(
            label.to_ascii_lowercase().as_str(),
            "```html" | "```svg" | "```"
        ) {
            let start = offset + line.len();
            let rest = &source[start..];
            let mut relative = 0;
            for end in rest.split_inclusive('\n') {
                if end.trim() == "```" {
                    return rest[..relative].trim_end_matches(['\r', '\n']);
                }
                relative += end.len();
            }
            break;
        }
        offset += line.len();
    }
    raw
}
fn source_for(app: &App, id: &str) -> ApiResult<String> {
    history::valid_id(id)?;
    let value = app.history.detail(id)?;
    if value["record"]["kind"] != "pelican" || value["record"]["state"] != "completed" {
        return Err(api_error(404, "该记录没有已完成的 HTML"));
    }
    let source = value["record"]["result"]["html"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= LIMIT)
        .ok_or_else(|| api_error(404, "HTML 不存在或超过预览上限"))?;
    Ok(unpack(source).to_owned())
}
fn query_id(query: &str) -> ApiResult<&str> {
    let id = query
        .strip_prefix("id=")
        .ok_or_else(|| api_error(400, "缺少评测记录标识"))?;
    history::valid_id(id)?;
    Ok(id)
}

// A direct browser navigation uses the exact resource target the host chose
// for the authenticated detail request. No public route, no bearer tokens,
// no publicly shared preview URL, no guessing the instance or revision.
pub fn links(call: &TypedCall<ManagementRequest>, id: &str) -> Option<Value> {
    let context = call.context.request.as_ref()?;
    let uri = context.uri.split('?').next()?;
    let prefix = uri.strip_suffix("/api/api/history-detail")?;
    if !prefix.starts_with('/')
        || prefix.starts_with("//")
        || prefix.contains(['\\', '#', '?'])
        || !prefix.contains("/api/admin/plugins/extensions/")
        || prefix.chars().any(char::is_control)
    {
        return None;
    }
    let origin = call
        .request
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("origin"))
        .and_then(|h| std::str::from_utf8(&h.value).ok())
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"));
    Some(json!({
        "preview_path":format!("{prefix}/api/api/html-preview?id={id}"),
        "download_path":format!("{prefix}/api/api/html-download?id={id}"),
        "origin":origin,
    }))
}

pub fn response(
    app: &App,
    call: &TypedCall<ManagementRequest>,
) -> ApiResult<TypedReply<ManagementResponse>> {
    if !call.payload.is_empty() {
        return Err(api_error(400, "此接口不接受请求正文"));
    }
    let id = query_id(&call.request.query)?;
    let source = source_for(app, id)?;
    let download = call.request.path == "api/html-download";
    let disposition = if download {
        format!("attachment; filename=\"pelican-{id}.html\"")
    } else {
        "inline".to_owned()
    };
    let headers = vec![
        // Repeat the host's policy explicitly and strengthen frame isolation.
        // A separate top-level navigation cannot acquire the admin origin.
        header("content-security-policy", CSP),
        header("content-disposition", &disposition),
        header("cache-control", "private, no-store"),
        header("referrer-policy", "no-referrer"),
        header("x-content-type-options", "nosniff"),
        header("cross-origin-opener-policy", "same-origin"),
        header(
            "permissions-policy",
            "camera=(), microphone=(), geolocation=(), payment=()",
        ),
    ];
    Ok(TypedReply::new(ManagementResponse {
        status: 200,
        content_type: HTML.into(),
        headers,
    })
    .with_payload(source.into_bytes()))
}

pub fn routes() -> Vec<gateway_plugin_sdk::call::management::ManagementRoute> {
    ["api/html-preview", "api/html-download"]
        .into_iter()
        .map(
            |path| gateway_plugin_sdk::call::management::ManagementRoute {
                method: "GET".into(),
                path: path.into(),
                request_content_types: vec![],
                response_content_types: vec![HTML.into(), JSON.into()],
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_keeps_full_document_scripts_and_css() {
        let text = "<!doctype html>\n<html><style>body{margin:0}</style><svg></svg><script>document.body.animate([],100)</script></html>";
        assert_eq!(unpack(text), text);
        assert_eq!(
            unpack(&format!("Here is the result:\n```html\n{text}\n```\n")),
            text
        );
        assert_eq!(unpack("plain HTML"), "plain HTML");
        let embedded = r#"  <!doctype html><script>const s=`
```html
foo
```
`</script>  "#;
        assert_eq!(unpack(embedded), embedded);
        assert!(CSP.contains("sandbox allow-scripts"));
        assert!(!CSP.contains("allow-same-origin"));
        assert!(CSP.contains("connect-src 'none'"));
        assert!(CSP.contains("frame-ancestors 'none'"));
    }
    #[test]
    fn only_exact_record_id_query_is_accepted() {
        let id = "a".repeat(32);
        assert_eq!(query_id(&format!("id={id}")).unwrap(), id);
        for query in ["id=../secret", "id=a&x=b", "id=%2e%2e", "", "id=a&id=b"] {
            assert!(query_id(query).is_err());
        }
    }
}
