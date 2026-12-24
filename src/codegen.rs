//! 把请求变成别的语言的代码；地址、请求头和请求体都已经替换好变量。

use crate::{
    http::{Body, Part, Piece, Request},
    import::to_curl,
};
use std::path::Path;

/// 名称、编辑器的语法高亮和生成方法。
pub const TARGETS: [(&str, &str, fn(&Request) -> String); 4] = [("cURL", "bash", to_curl), ("JavaScript", "javascript", javascript), ("Python", "python", python), ("Go", "go", go)];

/// 双引号字符串。JSON 的转义在这几种语言里都认。
fn quote(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

fn path_text(path: &Path) -> String {
    quote(&path.display().to_string())
}

fn file_name(path: &Path) -> String {
    quote(&path.file_name().unwrap_or_default().to_string_lossy())
}

/// 要写出来的请求头；长度让对方的库自己算，表单的 Content-Type 也由它带上，分隔符才对得上。
fn headers(request: &Request) -> impl Iterator<Item = &(String, String)> {
    let form = matches!(request.body, Body::Form { .. });
    request.headers.iter().filter(move |(k, _)| !k.eq_ignore_ascii_case("content-length") && !(form && k.eq_ignore_ascii_case("content-type")))
}

fn header_lines(request: &Request, indent: &str) -> String {
    headers(request).map(|(k, v)| format!("{indent}{}: {},\n", quote(k), quote(v))).collect()
}

/// 每一行前面加上缩进，第一行除外。
fn shift(text: &str, indent: &str) -> String {
    text.replace('\n', &format!("\n{indent}"))
}

// ---- JavaScript ----

/// JSON 能不能直接写成 JavaScript 的对象：太大的数字会丢精度。
fn literal(text: &str) -> Option<String> {
    fn exact(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Number(n) => n.as_f64().is_some_and(|n| n.abs() < 9e15),
            serde_json::Value::Array(list) => list.iter().all(exact),
            // 这个名字在对象里有特别的意思
            serde_json::Value::Object(map) => !map.contains_key("__proto__") && map.values().all(exact),
            _ => true,
        }
    }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    ((value.is_object() || value.is_array()) && exact(&value)).then(|| serde_json::to_string_pretty(&value).unwrap_or_default())
}

fn javascript(request: &Request) -> String {
    let (mut before, mut files) = (String::new(), false);
    let body = match &request.body {
        Body::Text(text) if text.is_empty() => String::new(),
        Body::Text(text) => match literal(text) {
            Some(json) => format!("  body: JSON.stringify({}),\n", shift(&json, "  ")),
            None => format!("  body: {},\n", quote(text)),
        },
        Body::File(path) => {
            files = true;
            format!("  body: fs.readFileSync({}),\n", path_text(path))
        }
        Body::Form { parts, .. } => {
            before = "const form = new FormData();\n".into();
            for Part { name, content, mime } in parts {
                let (name, kind) = (quote(name), quote(mime));
                before += &match content {
                    Piece::Text(text) if mime.is_empty() => format!("form.append({name}, {});\n", quote(text)),
                    Piece::Text(text) => format!("form.append({name}, new Blob([{}], {{ type: {kind} }}));\n", quote(text)),
                    Piece::File(path) => {
                        files = true;
                        format!("form.append({name}, new Blob([fs.readFileSync({})], {{ type: {kind} }}), {});\n", path_text(path), file_name(path))
                    }
                };
            }
            before += "\n";
            "  body: form,\n".into()
        }
    };
    let lines = header_lines(request, "    ");
    let lines = if lines.is_empty() { lines } else { format!("  headers: {{\n{lines}  }},\n") };
    let import = if files { "import fs from \"node:fs\";\n\n" } else { "" };
    format!("{import}{before}const response = await fetch({}, {{\n  method: {},\n{lines}{body}}});\nconsole.log(response.status, await response.text());\n", quote(&request.url), quote(&request.method))
}

// ---- Python ----

fn python(request: &Request) -> String {
    let block = |text: &str| if text.contains('\n') && !text.contains(['\\', '\r']) && !text.contains("\"\"\"") && !text.ends_with('"') { format!("\"\"\"{text}\"\"\"") } else { quote(text) };
    let body = match &request.body {
        Body::Text(text) if text.is_empty() => String::new(),
        Body::Text(text) => format!("    data={}.encode(\"utf-8\"),\n", block(text)),
        Body::File(path) => format!("    data=open({}, \"rb\"),\n", path_text(path)),
        Body::Form { parts, .. } => {
            let rows = parts.iter().map(|Part { name, content, mime }| {
                let mime = if mime.is_empty() { String::new() } else { format!(", {}", quote(mime)) };
                match content {
                    Piece::Text(text) => format!("        ({}, (None, {}{mime})),\n", quote(name), quote(text)),
                    Piece::File(path) => format!("        ({}, ({}, open({}, \"rb\"){mime})),\n", quote(name), file_name(path), path_text(path)),
                }
            });
            format!("    files=[\n{}    ],\n", rows.collect::<String>())
        }
    };
    let lines = header_lines(request, "        ");
    let lines = if lines.is_empty() { lines } else { format!("    headers={{\n{lines}    }},\n") };
    format!("import requests\n\nresponse = requests.request(\n    {},\n    {},\n{lines}{body})\nprint(response.status_code, response.text)\n", quote(&request.method), quote(&request.url))
}

// ---- Go ----

fn go(request: &Request) -> String {
    let block = |text: &str| if text.contains(['\n', '"']) && !text.contains(['`', '\r', '\u{feff}', '\0']) { format!("`{text}`") } else { quote(text) };
    let check = "\tif err != nil {\n\t\tpanic(err)\n\t}\n";
    let mut imports = vec!["fmt", "io", "net/http"];
    let (mut before, mut body, mut after, mut helper) = (String::new(), "nil", String::new(), "");
    match &request.body {
        Body::Text(text) if text.is_empty() => {}
        Body::Text(text) => {
            imports.push("strings");
            before = format!("\tbody := strings.NewReader({})\n", block(text));
            body = "body";
        }
        Body::File(path) => {
            imports.push("os");
            before = format!("\tbody, err := os.Open({})\n{check}\tdefer body.Close()\n", path_text(path));
            body = "body";
        }
        Body::Form { parts, .. } => {
            imports.extend(["bytes", "mime/multipart", "net/textproto", "strings"]);
            before = "\tvar body bytes.Buffer\n\tform := multipart.NewWriter(&body)\n".into();
            for Part { name, content, mime } in parts {
                let safe = |text: &str| text.replace('"', "%22").replace(['\r', '\n'], " ");
                let mut place = format!("form-data; name=\"{}\"", safe(name));
                let content = match content {
                    Piece::Text(text) => format!("strings.NewReader({})", block(text)),
                    Piece::File(path) => {
                        if !imports.contains(&"os") {
                            imports.push("os");
                        }
                        place += &format!("; filename=\"{}\"", safe(&path.file_name().unwrap_or_default().to_string_lossy()));
                        format!("open({})", path_text(path))
                    }
                };
                before += &format!("\tadd(form, {}, {}, {content})\n", quote(&place), quote(mime));
            }
            before += "\tform.Close()\n";
            body = "&body";
            after = "\trequest.Header.Set(\"Content-Type\", form.FormDataContentType())\n".into();
            helper = GO_ADD;
        }
    }
    for (k, v) in headers(request) {
        after += &if k.eq_ignore_ascii_case("host") { format!("\trequest.Host = {}\n", quote(v)) } else { format!("\trequest.Header.Add({}, {})\n", quote(k), quote(v)) };
    }
    imports.sort();
    let imports: String = imports.iter().map(|name| format!("\t\"{name}\"\n")).collect();
    let open = if before.contains(" open(") { GO_OPEN } else { "" };
    format!(
        "package main\n\nimport (\n{imports})\n\nfunc main() {{\n{before}\trequest, err := http.NewRequest({}, {}, {body})\n{check}{after}\tresponse, err := http.DefaultClient.Do(request)\n{check}\tdefer response.Body.Close()\n\tdata, err := io.ReadAll(response.Body)\n{check}\tfmt.Println(response.StatusCode, string(data))\n}}\n{helper}{open}",
        quote(&request.method),
        quote(&request.url),
    )
}

const GO_ADD: &str = "
func add(form *multipart.Writer, place, kind string, content io.Reader) {
	header := textproto.MIMEHeader{\"Content-Disposition\": {place}}
	if kind != \"\" {
		header.Set(\"Content-Type\", kind)
	}
	part, err := form.CreatePart(header)
	if err == nil {
		_, err = io.Copy(part, content)
	}
	if err != nil {
		panic(err)
	}
}
";

const GO_OPEN: &str = "
func open(path string) io.Reader {
	file, err := os.Open(path)
	if err != nil {
		panic(err)
	}
	return file
}
";
