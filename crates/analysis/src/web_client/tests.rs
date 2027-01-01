use super::*;
use crate::web_openapi::export_openapi;
use serde_json::{Value, json};

fn export(har: &Value, hidden: &[&str], literal: &[&str]) -> Value {
    let hidden: Vec<String> = hidden.iter().map(|s| s.to_string()).collect();
    let literal: Vec<String> = literal.iter().map(|s| s.to_string()).collect();
    export_openapi(har.to_string().as_bytes(), &hidden, &literal, 1000).unwrap()
}

fn har(entries: Vec<Value>) -> Value {
    json!({"log": {"version": "1.2", "entries": entries}})
}

fn entry(method: &str, url: &str, status: u64, request: Option<(&str, &str)>, response: Option<(&str, &str)>) -> Value {
    let mut req = json!({"method": method, "url": url, "headers": []});
    if let Some((mime, text)) = request {
        req["postData"] = json!({"mimeType": mime, "text": text});
    }
    let content = match response {
        Some((mime, text)) => json!({"size": text.len(), "mimeType": mime, "text": text}),
        None => json!({"size": 0, "mimeType": ""}),
    };
    json!({"request": req, "response": {"status": status, "headers": [], "content": content}})
}

fn sample_har() -> Value {
    har(vec![
        entry(
            "GET",
            "https://api.one.test/v1/users/42?page=2",
            200,
            None,
            Some(("application/json", r#"{"id":42,"name":"Ann","nickname":"A","tags":["x"],"team":{"code":"T"}}"#)),
        ),
        entry("GET", "https://api.one.test/v1/users/7", 200, None, Some(("application/json", r#"{"id":7,"name":"Bob","team":{"code":"U"}}"#))),
        entry("POST", "https://api.one.test/v1/users", 201, Some(("application/json", r#"{"name":"Zed"}"#)), Some(("application/json", r#"{"id":1}"#))),
        entry("GET", "https://cdn.two.test/static/app.css", 200, None, Some(("text/css", "body{}"))),
    ])
}

fn files_text(clients: &[GeneratedClient]) -> String {
    let mut all = String::new();
    for c in clients {
        all.push_str(&c.host);
        all.push_str(&c.readme);
        all.push_str(&c.code);
    }
    all
}

fn options(language: Language, only_hosts: &[&str]) -> ClientOptions {
    ClientOptions { only_hosts: only_hosts.iter().map(|s| s.to_string()).collect(), ..ClientOptions::new(language) }
}

#[test]
fn python_and_typescript_clients_hold_types_and_no_recorded_values() {
    let exported = export(&sample_har(), &[], &["v1", "users"]);
    let py_result = generate_clients(&exported, &options(Language::Python, &[])).unwrap();
    assert_eq!(py_result.static_operations_skipped, 1);
    assert_eq!(py_result.operations_skipped, 0);
    assert_eq!(py_result.clients.len(), 1);
    let py = &py_result.clients;
    let api = py.iter().find(|c| c.host == "api.one.test").unwrap();
    assert_eq!((api.folder.as_str(), api.operations, api.samples), ("api.one.test", 2, 3));
    let code = &api.code;
    assert!(code.contains("class Client:"), "{code}");
    assert!(code.contains("def get_v1_users_by_n(self, n: int, *, query: Optional[GetV1UsersByNQuery] = None) -> GetV1UsersByNResponse200:"), "{code}");
    assert!(code.contains("path = \"/v1/users/\" + urllib.parse.quote(str(n), safe=\"\")"), "{code}");
    assert!(code.contains("content_type=\"application/json\""), "{code}");
    assert!(code.contains("def post_v1_users(self, *, body: PostV1UsersRequest) -> PostV1UsersResponse201:"), "{code}");
    assert!(code.contains("\"id\": int"), "{code}");
    assert!(code.contains("\"name\": str"), "{code}");
    assert!(code.contains("\"nickname\": NotRequired[str]"), "{code}");
    assert!(code.contains("\"tags\": NotRequired[List[str]]"), "{code}");
    assert!(code.contains("GetV1UsersByNResponse200Team = TypedDict(\"GetV1UsersByNResponse200Team\", {\"code\": str})"), "{code}");
    assert!(code.contains("API_BASE_URL") && code.contains("API_TOKEN") && code.contains("API_COOKIE"), "{code}");
    assert!(code.contains("DEFAULT_BASE_URL = \"https://api.one.test\""), "{code}");
    assert!(api.readme.contains("`GET /v1/users/{n}`: `get_v1_users_by_n` (2 sample(s); statuses: 200)"), "{}", api.readme);
    // Static files are skipped by default; include_static keeps the stylesheet client.
    let mut keep_static = options(Language::Python, &[]);
    keep_static.include_static = true;
    let with_static = generate_clients(&exported, &keep_static).unwrap();
    assert_eq!(with_static.static_operations_skipped, 0);
    assert_eq!(with_static.clients.len(), 2);
    let cdn = with_static.clients.iter().find(|c| c.host == "cdn.two.test").unwrap();
    assert_eq!(cdn.operations, 1);
    assert!(cdn.code.contains("class Client:") && cdn.code.contains("def get_by_segment_1_by_segment_2"), "{}", cdn.code);

    let ts_result = generate_clients(&exported, &options(Language::TypeScript, &[])).unwrap();
    let ts = &ts_result.clients;
    let api = ts.iter().find(|c| c.host == "api.one.test").unwrap();
    let code = &api.code;
    assert!(code.contains("export interface GetV1UsersByNResponse200 {"), "{code}");
    assert!(code.contains("  id: number;\n  name: string;\n  nickname?: string;\n  tags?: string[];\n  team: GetV1UsersByNResponse200Team;"), "{code}");
    assert!(code.contains("export interface GetV1UsersByNResponse200Team {\n  code: string;\n}"), "{code}");
    assert!(
        code.contains("async getV1UsersByN(n: number, options: { query?: GetV1UsersByNQuery; signal?: AbortSignal } = {}): Promise<GetV1UsersByNResponse200>"),
        "{code}"
    );
    assert!(code.contains("const path = \"/v1/users/\" + encodeURIComponent(String(n));"), "{code}");
    assert!(code.contains("async postV1Users(options: { body: PostV1UsersRequest; signal?: AbortSignal }): Promise<PostV1UsersResponse201>"), "{code}");
    assert!(code.contains("contentType: \"application/json\""), "{code}");
    assert!(code.contains("API_TOKEN") && code.contains("API_COOKIE") && code.contains("fetch"), "{code}");
    assert!(code.contains("const init: RequestInit = { method, headers };"), "{code}");
    assert!(code.contains("query?: object | undefined;"), "{code}");
    assert!(code.contains("if (!hasHeader(\"content-type\")) headers[\"Content-Type\"] = \"application/json\";"), "{code}");
    assert!(api.readme.contains("`getV1UsersByN`"), "{}", api.readme);

    for text in [files_text(py), files_text(ts)] {
        for value in ["Ann", "Bob", "Zed"] {
            assert!(!text.contains(value), "sample value {value:?} leaked: {text}");
        }
    }
}

#[test]
fn hidden_literal_segments_stay_parameters_and_never_reach_the_client() {
    let exported = export(&sample_har(), &["users"], &["v1", "users"]);
    assert_eq!(exported["literal_segments"]["applied"], json!(["v1"]));
    assert_eq!(exported["literal_segments"]["rejected_as_hidden_values"], json!(1));
    for language in [Language::Python, Language::TypeScript] {
        let result = generate_clients(&exported, &options(language, &["api.one.test"])).unwrap();
        assert_eq!(result.clients.len(), 1);
        let text = files_text(&result.clients);
        assert!(!text.contains("users"), "hidden word leaked for {}: {text}", language.name());
        assert!(text.contains("get_v1_by_segment_1_by_n") || text.contains("getV1BySegment1ByN"), "{text}");
        assert!(text.contains("/v1/{segment_1}/{n}"), "{text}");
    }
}

#[test]
fn odd_field_names_and_nullable_or_multi_type_values_keep_their_types() {
    let har = har(vec![entry(
        "GET",
        "https://h.test/items",
        200,
        None,
        Some(("application/json", r#"{"first name":"x","maybe":null,"mixed":3,"rows":[{"id":1,"extra":true}]}"#)),
    )]);
    let exported = export(&har, &[], &["items"]);
    let py = generate_clients(&exported, &options(Language::Python, &[])).unwrap();
    let code = &py.clients[0].code;
    assert!(code.contains("\"first name\": str"), "{code}");
    assert!(code.contains("\"maybe\": None"), "{code}");
    assert!(code.contains("\"mixed\": int"), "{code}");
    assert!(code.contains("\"rows\": List[GetItemsResponse200RowsItem]"), "{code}");
    // Fields inside arrays are never required: the item's fields are optional.
    assert!(
        code.contains("GetItemsResponse200RowsItem = TypedDict(\"GetItemsResponse200RowsItem\", {\"extra\": NotRequired[bool], \"id\": NotRequired[int]})"),
        "{code}"
    );

    let ts = generate_clients(&exported, &options(Language::TypeScript, &[])).unwrap();
    let code = &ts.clients[0].code;
    assert!(code.contains("\"first name\": string;"), "{code}");
    assert!(code.contains("maybe: null;"), "{code}");
    assert!(code.contains("mixed: number;"), "{code}");
    assert!(code.contains("export interface GetItemsResponse200RowsItem {\n  extra?: boolean;\n  id?: number;\n}"), "{code}");
}

#[test]
fn form_bodies_query_parameters_and_empty_responses() {
    let har = har(vec![
        entry("POST", "https://h.test/form", 204, Some(("application/x-www-form-urlencoded", "k=v&first+name=x")), None),
        entry("GET", "https://h.test/search?q=one&page=2", 200, None, Some(("application/json", "{}"))),
        entry("GET", "https://h.test/search?q=two", 200, None, Some(("application/json", "{}"))),
    ]);
    let exported = export(&har, &[], &["form", "search"]);
    let py = generate_clients(&exported, &options(Language::Python, &[])).unwrap();
    let code = &py.clients[0].code;
    assert!(code.contains("PostFormRequest = TypedDict(\"PostFormRequest\", {\"first name\": str, \"k\": str})"), "{code}");
    assert!(code.contains("def post_form(self, *, body: PostFormRequest) -> None:"), "{code}");
    assert!(code.contains("content_type=\"application/x-www-form-urlencoded\""), "{code}");
    assert!(code.contains("GetSearchQuery = TypedDict(\"GetSearchQuery\", {\"page\": NotRequired[Any], \"q\": Any})"), "{code}");
    assert!(code.contains("def get_search(self, *, query: Optional[GetSearchQuery] = None) -> Dict[str, Any]:"), "{code}");
    assert!(code.contains("query=dict(query) if query is not None else None"), "{code}");

    let ts = generate_clients(&exported, &options(Language::TypeScript, &[])).unwrap();
    let code = &ts.clients[0].code;
    assert!(code.contains("export interface PostFormRequest {\n  \"first name\": string;\n  k: string;\n}"), "{code}");
    assert!(code.contains("async postForm(options: { body: PostFormRequest; signal?: AbortSignal }): Promise<void>"), "{code}");
    assert!(code.contains("export interface GetSearchQuery {\n  page?: unknown;\n  q: unknown;\n}"), "{code}");
    assert!(code.contains("async getSearch(options: { query?: GetSearchQuery; signal?: AbortSignal } = {}): Promise<Record<string, unknown>>"), "{code}");
}

#[test]
fn folder_names_are_safe_and_unique_and_hosts_can_be_filtered() {
    let har = har(vec![
        entry("GET", "http://a.test:8080/x", 200, None, Some(("application/json", "{}"))),
        entry("GET", "http://a.test_8080/y", 200, None, Some(("application/json", "{}"))),
        entry("GET", "http://con/z", 200, None, Some(("application/json", "{}"))),
    ]);
    let exported = export(&har, &[], &["x", "y", "z"]);
    let result = generate_clients(&exported, &options(Language::Python, &[])).unwrap();
    let folders: Vec<&str> = result.clients.iter().map(|c| c.folder.as_str()).collect();
    assert_eq!(folders, ["a.test_8080", "a.test_8080_2", "_con"]);
    assert!(result.clients.iter().all(|c| !c.folder.contains([':', '/', '\\']) && !c.folder.ends_with('.')));
    let only = generate_clients(&exported, &options(Language::Python, &["a.test"])).unwrap();
    assert_eq!(only.clients.len(), 1, "a host without a port matches the recorded host with that port");
    let one = generate_clients(&exported, &options(Language::Python, &["con"])).unwrap();
    assert_eq!(one.clients.len(), 1);
    assert_eq!(one.clients[0].host, "con");
}

#[test]
fn a_capture_without_operations_is_an_error() {
    let exported = export(&har(vec![]), &[], &[]);
    let err = generate_clients(&exported, &options(Language::Python, &[])).unwrap_err();
    assert!(err.contains("no API operation"), "{err}");
    let exported = export(&sample_har(), &[], &["v1", "users"]);
    let err = generate_clients(&exported, &options(Language::TypeScript, &["missing.test"])).unwrap_err();
    assert!(err.contains("only_hosts"), "{err}");
    // A capture with only static files names the static skip and stays empty without include_static.
    let static_only = export(&har(vec![entry("GET", "https://cdn.test/app.css", 200, None, Some(("text/css", "body{}")))]), &[], &[]);
    let err = generate_clients(&static_only, &options(Language::Python, &[])).unwrap_err();
    assert!(err.contains("no API operation") && err.contains("include_static"), "{err}");
    let mut keep_static = options(Language::Python, &[]);
    keep_static.include_static = true;
    let kept = generate_clients(&static_only, &keep_static).unwrap();
    assert_eq!(kept.clients.len(), 1);
}

#[test]
fn root_readme_lists_every_client() {
    let exported = export(&sample_har(), &[], &["v1", "users"]);
    let result = generate_clients(&exported, &options(Language::TypeScript, &[])).unwrap();
    let readme = root_readme(Language::TypeScript, "cap.har", &result);
    assert!(readme.contains("Source: `cap.har`"), "{readme}");
    assert!(readme.contains("`clients/api.one.test/client.ts`"), "{readme}");
    assert!(!readme.contains("cdn.two.test"), "{readme}");
    assert!(readme.contains("1 static-file operation(s)") && readme.contains("include_static"), "{readme}");
    assert!(readme.contains("not called against the live site"), "{readme}");
    let mut keep_static = options(Language::TypeScript, &[]);
    keep_static.include_static = true;
    let with_static = generate_clients(&exported, &keep_static).unwrap();
    let readme = root_readme(Language::TypeScript, "cap.har", &with_static);
    assert!(readme.contains("`clients/cdn.two.test/client.ts`"), "{readme}");
}

#[test]
fn export_caps_leave_operations_out_and_are_counted() {
    let exported = export(&sample_har(), &[], &["v1", "users"]);
    let mut unlimited = options(Language::Python, &[]);
    unlimited.include_static = true;
    let all = generate_clients(&exported, &unlimited).unwrap();
    assert_eq!(all.clients.len(), 2);
    let result = generate_clients_within(&exported, &unlimited, 2, MAX_BYTES).unwrap();
    assert_eq!(result.clients.len(), 1);
    assert_eq!(result.clients[0].host, "api.one.test");
    assert_eq!(result.clients[0].operations, 2);
    assert_eq!(result.operations_skipped, 1);
    assert_eq!(result.static_operations_skipped, 0);
    let readme = root_readme(Language::Python, "cap.har", &result);
    assert!(readme.contains("1 operation(s) were left out by the export limits"), "{readme}");

    let first_size = all.clients[0].code.len() + all.clients[0].readme.len();
    let result = generate_clients_within(&exported, &unlimited, MAX_OPERATIONS, first_size).unwrap();
    assert_eq!(result.clients.len(), 1);
    assert_eq!(result.operations_skipped, all.clients[1].operations);
    let too_small = generate_clients_within(&exported, &unlimited, MAX_OPERATIONS, 10).unwrap_err();
    assert!(too_small.contains("export limit"), "{too_small}");
}

#[test]
fn a_redacted_host_gets_a_placeholder_default_url_and_asks_for_api_base_url() {
    let har = har(vec![entry("GET", "https://secret.example.test/items", 200, None, Some(("application/json", "{}")))]);
    let exported = export(&har, &["secret"], &["items"]);
    for language in [Language::Python, Language::TypeScript] {
        let result = generate_clients(&exported, &options(language, &[])).unwrap();
        assert_eq!(result.clients.len(), 1);
        let client = &result.clients[0];
        assert!(!client.host.contains("secret"), "{}", client.host);
        assert!(!client.folder.contains("secret"), "{}", client.folder);
        assert!(client.code.contains("\"https://example.invalid\""), "{}", client.code);
        assert!(!client.code.contains("[redacted]"), "{}", client.code);
        assert!(client.readme.contains("the captured host was redacted"), "{}", client.readme);
    }
}

#[test]
fn multipart_body_fields_and_content_type_are_generated() {
    let har = har(vec![json!({
        "request": {
            "method": "POST",
            "url": "https://h.test/upload",
            "headers": [],
            "postData": {
                "mimeType": "multipart/form-data; boundary=x",
                "text": "--x\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nhello\r\n--x--\r\n",
                "params": [{"name": "title", "value": "hello"}]
            }
        },
        "response": {"status": 200, "headers": [], "content": {"size": 2, "mimeType": "application/json", "text": "{\"ok\":true}"}}
    })]);
    let exported = export(&har, &[], &["upload"]);
    let py = generate_clients(&exported, &options(Language::Python, &[])).unwrap();
    let code = &py.clients[0].code;
    assert!(code.contains("PostUploadRequest = TypedDict(\"PostUploadRequest\", {\"title\": str})"), "{code}");
    assert!(code.contains("content_type=\"multipart/form-data\""), "{code}");
    assert!(code.contains("if \"multipart/form-data\" in kind:"), "{code}");
    assert!(code.contains("def _form_name(name: Any) -> str:"), "{code}");
    assert!(code.contains("boundary = \"----craft-anything-\" + os.urandom(16).hex()"), "{code}");
    assert!(code.contains("name=\"{_form_name(name)}\""), "{code}");
    assert!(!code.contains("hello"), "{code}");
    assert!(
        py.clients[0]
            .readme
            .contains("When requests for one operation used several content types, the client sends the first of JSON, form-urlencoded or multipart."),
        "{}",
        py.clients[0].readme
    );
    let ts = generate_clients(&exported, &options(Language::TypeScript, &[])).unwrap();
    let code = &ts.clients[0].code;
    assert!(code.contains("export interface PostUploadRequest {\n  title: string;\n}"), "{code}");
    assert!(code.contains("contentType: \"multipart/form-data\""), "{code}");
    assert!(code.contains("new FormData()"), "{code}");
    assert!(code.contains("if (options.body !== undefined && options.body !== null)"), "{code}");
    assert!(!code.contains("hello"), "{code}");
}

#[test]
fn a_text_body_is_sent_as_a_string_with_its_recorded_content_type() {
    let har = har(vec![entry("POST", "https://h.test/message", 200, Some(("text/plain", "hello there")), Some(("application/json", "{\"ok\":true}")))]);
    let exported = export(&har, &[], &["message"]);
    let py = generate_clients(&exported, &options(Language::Python, &[])).unwrap();
    let code = &py.clients[0].code;
    assert!(code.contains("def post_message(self, *, body: Any) -> PostMessageResponse200:"), "{code}");
    assert!(code.contains("content_type=\"text/plain\""), "{code}");
    assert!(code.contains("if isinstance(body, (str, bytes)) and content_type:"), "{code}");
    assert!(!code.contains("hello there"), "{code}");
    assert!(py.clients[0].readme.contains("any other content type sends a string as recorded"), "{}", py.clients[0].readme);
    let ts = generate_clients(&exported, &options(Language::TypeScript, &[])).unwrap();
    let code = &ts.clients[0].code;
    assert!(code.contains("async postMessage(options: { body: unknown; signal?: AbortSignal }): Promise<PostMessageResponse200>"), "{code}");
    assert!(code.contains("contentType: \"text/plain\""), "{code}");
    assert!(code.contains("typeof options.body === \"string\""), "{code}");
    assert!(!code.contains("hello there"), "{code}");
}

#[test]
fn path_parameter_identifiers_are_unique_after_cleaning() {
    let exported = json!({"documents": [{
        "host": "h.test",
        "openapi": {
            "openapi": "3.1.0",
            "servers": [{"url": "https://h.test"}],
            "paths": {"/items/{a-b}/{a_b}": {"get": {
                "operationId": "get_item",
                "parameters": [
                    {"name": "a-b", "in": "path", "required": true, "schema": {"type": "string"}},
                    {"name": "a_b", "in": "path", "required": true, "schema": {"type": "string"}}
                ],
                "responses": {"200": {"description": "ok"}}
            }}}

        }
    }]});
    let py = generate_clients(&exported, &options(Language::Python, &[])).unwrap();
    let client = &py.clients[0];
    assert!(client.code.contains("def get_item(self, a_b: str, a_b_2: str) -> None:"), "{}", client.code);
    assert!(
        client.code.contains("path = \"/items/\" + urllib.parse.quote(str(a_b), safe=\"\") + \"/\" + urllib.parse.quote(str(a_b_2), safe=\"\")"),
        "{}",
        client.code
    );
    assert_eq!(client.smoke.calls.len(), 1);
    assert_eq!(client.smoke.calls[0].path, "/items/x/x");
    assert!(client.smoke.script.contains("c.get_item(\"x\", \"x\")"), "{}", client.smoke.script);

    let ts = generate_clients(&exported, &options(Language::TypeScript, &[])).unwrap();
    let client = &ts.clients[0];
    assert!(client.code.contains("async getItem(a_b: string, a_b_2: string, options: { signal?: AbortSignal } = {})"), "{}", client.code);
    assert_eq!(client.smoke.calls[0].path, "/items/x/x");
    assert!(client.smoke.script.contains("await c.getItem(\"x\", \"x\");"), "{}", client.smoke.script);
}

#[test]
fn header_names_and_reserved_method_names_are_made_unique() {
    let exported = json!({"documents": [{
        "host": "h.test",
        "openapi": {
            "openapi": "3.1.0",
            "servers": [{"url": "https://h.test"}],
            "paths": {
                "/items/{id}": {"get": {
                    "operationId": "_request",
                    "parameters": [
                        {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}},
                        {"name": "X-Trace", "in": "header", "schema": {"type": "string"}},
                        {"name": "X_Trace", "in": "header", "schema": {"type": "string"}}
                    ],
                    "responses": {"200": {"description": "ok"}}
                }},
                "/other": {"get": {"operationId": "headers", "responses": {"200": {"description": "ok"}}}}
            }
        }
    }]});
    let py = generate_clients(&exported, &options(Language::Python, &[])).unwrap();
    let client = &py.clients[0];
    assert!(
        client.code.contains("def _request_2(self, id: str, *, x_trace: Optional[str] = None, x_trace_2: Optional[str] = None) -> None:"),
        "{}",
        client.code
    );
    assert!(client.code.contains("def headers_2(self) -> None:"), "{}", client.code);
    assert!(client.smoke.script.contains("c._request_2(\"x\", x_trace=\"x\", x_trace_2=\"x\")"), "{}", client.smoke.script);

    let ts = generate_clients(&exported, &options(Language::TypeScript, &[])).unwrap();
    let client = &ts.clients[0];
    assert!(client.code.contains("async request_(id: string, options: { xTrace?: string; xTrace_2?: string; signal?: AbortSignal } = {})"), "{}", client.code);
    assert!(client.code.contains("async headers_2(options: { signal?: AbortSignal } = {})"), "{}", client.code);
    assert!(client.smoke.script.contains("await c.headers_2();"), "{}", client.smoke.script);
}

#[test]
fn repeated_references_are_bounded() {
    let mut schemas = serde_json::Map::new();
    schemas.insert("Level0".into(), json!({"type": "string"}));
    for level in 1..=24 {
        schemas.insert(
            format!("Level{level}"),
            json!({"type": "object", "properties": {
                "a": {"$ref": format!("#/components/schemas/Level{}", level - 1)},
                "b": {"$ref": format!("#/components/schemas/Level{}", level - 1)}
            }}),
        );
    }
    let exported = json!({"documents": [{
        "host": "h.test",
        "openapi": {
            "openapi": "3.1.0",
            "servers": [{"url": "https://h.test"}],
            "components": {"schemas": Value::Object(schemas)},
            "paths": {"/deep": {"get": {"operationId": "get_deep", "responses": {"200": {"description": "ok", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Level24"}}}}}}}}
        }
    }]});
    let result = generate_clients(&exported, &options(Language::Python, &[])).unwrap();
    assert_eq!(result.clients[0].operations, 1);
    assert!(result.clients[0].code.contains("def get_deep(self) -> GetDeepResponse200:"), "{}", result.clients[0].code);
}

fn assert_reference(label: &str, actual: &str, expected: &str) {
    if actual != expected {
        let line = actual
            .lines()
            .zip(expected.lines())
            .position(|(a, b)| a != b)
            .map(|i| i + 1)
            .unwrap_or_else(|| actual.lines().count().min(expected.lines().count()) + 1);
        panic!("{label} differs from its reference file at line {line}");
    }
}

#[test]
fn complete_outputs_match_the_reference_files() {
    let har_value: Value = serde_json::from_str(include_str!("../../tests/fixtures/web_client/golden.har")).unwrap();
    let exported = export(&har_value, &[], &["v1", "users", "form", "upload", "message", "reserved", "keywords"]);
    for (language, client_file, readme_file, root_file) in [
        (
            Language::Python,
            include_str!("../../tests/fixtures/web_client/python_client.py"),
            include_str!("../../tests/fixtures/web_client/python_client_README.md"),
            include_str!("../../tests/fixtures/web_client/python_ROOT_README.md"),
        ),
        (
            Language::TypeScript,
            include_str!("../../tests/fixtures/web_client/typescript_client.ts"),
            include_str!("../../tests/fixtures/web_client/typescript_client_README.md"),
            include_str!("../../tests/fixtures/web_client/typescript_ROOT_README.md"),
        ),
    ] {
        let result = generate_clients(&exported, &options(language, &[])).unwrap();
        assert_eq!(result.clients.len(), 1);
        let client = &result.clients[0];
        assert_reference(&format!("{} client", language.name()), &client.code, client_file);
        assert_reference(&format!("{} client README", language.name()), &client.readme, readme_file);
        assert_reference(&format!("{} root README", language.name()), &root_readme(language, "golden.har", &result), root_file);
    }

    let openapi: Value = serde_json::from_str(include_str!("../../tests/fixtures/web_client/golden-openapi.json")).unwrap();
    let exported = json!({
        "documents": [{"host": "widgets.test", "operations": 2, "samples": 0, "openapi": openapi}],
        "entries_read": 2,
        "entries_skipped": {"unsupported_method": 0, "no_host": 0},
        "truncated": false,
        "literal_segments": {"applied": [], "rejected_as_hidden_values": 0},
    });
    for (language, client_file, readme_file, root_file) in [
        (
            Language::Python,
            include_str!("../../tests/fixtures/web_client/openapi_python_client.py"),
            include_str!("../../tests/fixtures/web_client/openapi_python_client_README.md"),
            include_str!("../../tests/fixtures/web_client/openapi_python_ROOT_README.md"),
        ),
        (
            Language::TypeScript,
            include_str!("../../tests/fixtures/web_client/openapi_typescript_client.ts"),
            include_str!("../../tests/fixtures/web_client/openapi_typescript_client_README.md"),
            include_str!("../../tests/fixtures/web_client/openapi_typescript_ROOT_README.md"),
        ),
    ] {
        let openapi_options = ClientOptions { source_is_openapi: true, ..options(language, &[]) };
        let result = generate_clients(&exported, &openapi_options).unwrap();
        assert_eq!(result.clients.len(), 1);
        let client = &result.clients[0];
        assert_reference(&format!("{} OpenAPI client", language.name()), &client.code, client_file);
        assert_reference(&format!("{} OpenAPI client README", language.name()), &client.readme, readme_file);
        assert_reference(&format!("{} OpenAPI root README", language.name()), &root_readme(language, "golden-openapi.json", &result), root_file);
    }
}
