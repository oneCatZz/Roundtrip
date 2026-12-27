//! 把请求变成别的语言的代码；地址、请求头和请求体都已经替换好变量。

use crate::{
    http::{Body, Part, Piece, Request},
    import::to_curl,
};
use std::path::Path;

/// 名称、编辑器的语法高亮和生成方法。
pub const TARGETS: [(&str, &str, fn(&Request) -> String); 7] = [("cURL", "bash", to_curl), ("JavaScript", "javascript", javascript), ("Python", "python", python), ("Go", "go", go), ("Java", "java", java), ("Rust", "rust", rust), ("PHP", "php", php)];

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

/// 编码好的地址；这几种语言的库不会自己处理空格和中文。
fn address(request: &Request) -> String {
    url::Url::parse(&request.url).map_or_else(|_| request.url.clone(), String::from)
}

/// 表单的 Content-Type，带着分隔符；自己拼请求体时要写出来。
fn form_type(request: &Request) -> Option<&str> {
    matches!(request.body, Body::Form { .. }).then(|| request.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.as_str())).flatten()
}

// ---- Java ----

fn java(request: &Request) -> String {
    let (mut before, mut lines, mut extra) = (String::new(), String::new(), "");
    let body = match &request.body {
        Body::Text(text) if text.is_empty() => "HttpRequest.BodyPublishers.noBody()".to_string(),
        Body::Text(text) => format!("HttpRequest.BodyPublishers.ofString({})", quote(text)),
        Body::File(path) => {
            extra = "import java.nio.file.Path;\n";
            format!("HttpRequest.BodyPublishers.ofFile(Path.of({}))", path_text(path))
        }
        Body::Form { .. } => {
            extra = "import java.io.ByteArrayOutputStream;\nimport java.nio.charset.StandardCharsets;\nimport java.nio.file.Files;\nimport java.nio.file.Path;\n";
            before = "        ByteArrayOutputStream body = new ByteArrayOutputStream();\n".into();
            for piece in request.body.pieces() {
                before += &match piece {
                    Piece::Text(text) => format!("        body.write({}.getBytes(StandardCharsets.UTF_8));\n", quote(&text)),
                    Piece::File(path) => format!("        body.write(Files.readAllBytes(Path.of({})));\n", path_text(&path)),
                };
            }
            "HttpRequest.BodyPublishers.ofByteArray(body.toByteArray())".into()
        }
    };
    if let Some(mime) = form_type(request) {
        lines = format!("            .header(\"Content-Type\", {})\n", quote(mime));
    }
    for (k, v) in headers(request) {
        // 这几个 Java 默认不让改，写了会报错
        let barred = ["host", "connection", "expect", "upgrade"].iter().any(|name| k.eq_ignore_ascii_case(name));
        lines += &if barred { format!("            // {k} is set by HttpClient\n") } else { format!("            .header({}, {})\n", quote(k), quote(v)) };
    }
    format!(
        "import java.net.URI;\nimport java.net.http.HttpClient;\nimport java.net.http.HttpRequest;\nimport java.net.http.HttpResponse;\n{extra}\npublic class Main {{\n    public static void main(String[] args) throws Exception {{\n{before}        HttpRequest request = HttpRequest.newBuilder(URI.create({}))\n            .method({}, {body})\n{lines}            .build();\n        HttpResponse<String> response = HttpClient.newHttpClient().send(request, HttpResponse.BodyHandlers.ofString());\n        System.out.println(response.statusCode() + \" \" + response.body());\n    }}\n}}\n",
        quote(&address(request)),
        quote(&request.method),
    )
}

// ---- Rust ----

fn rust(request: &Request) -> String {
    let block = |text: &str| if text.contains(['\n', '"']) && !text.contains("\"#") && !text.contains(|c: char| c.is_control() && c != '\n' && c != '\t') { format!("r#\"{text}\"#") } else { format!("{text:?}") };
    let path_of = |path: &Path| format!("{:?}", path.display().to_string());
    let (mut before, mut features) = (String::new(), "\"blocking\"");
    let body = match &request.body {
        Body::Text(text) if text.is_empty() => String::new(),
        Body::Text(text) => format!("        .body({})\n", block(text)),
        Body::File(path) => format!("        .body(std::fs::File::open({})?)\n", path_of(path)),
        Body::Form { parts, .. } => {
            features = "\"blocking\", \"multipart\"";
            before = "    use reqwest::blocking::multipart::{Form, Part};\n    let form = Form::new()".into();
            for Part { name, content, mime } in parts {
                let kind = if mime.is_empty() { String::new() } else { format!(".mime_str({mime:?})?") };
                before += &match content {
                    Piece::Text(text) => format!("\n        .part({name:?}, Part::text({}){kind})", block(text)),
                    Piece::File(path) => format!("\n        .part({name:?}, Part::file({})?{kind})", path_of(path)),
                };
            }
            before += ";\n";
            "        .multipart(form)\n".into()
        }
    };
    let lines: String = headers(request).map(|(k, v)| format!("        .header({k:?}, {v:?})\n")).collect();
    format!(
        "// Cargo.toml: reqwest = {{ version = \"0.12\", features = [{features}] }}\nfn main() -> Result<(), Box<dyn std::error::Error>> {{\n{before}    let response = reqwest::blocking::Client::new()\n        .request({:?}.parse()?, {:?})\n{lines}{body}        .send()?;\n    println!(\"{{}}\", response.status());\n    println!(\"{{}}\", response.text()?);\n    Ok(())\n}}\n",
        request.method,
        address(request),
    )
}

// ---- PHP ----

/// 单引号里只有引号和反斜杠要转义；有回车之类的控制字符才用双引号。
fn php_text(text: &str) -> String {
    if !text.contains(|c: char| c.is_control() && c != '\n' && c != '\t') {
        return format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"));
    }
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' | '"' | '$' => out.extend(['\\', c]),
            '\n' => out += "\\n",
            '\r' => out += "\\r",
            '\t' => out += "\\t",
            c if c.is_control() => out += &format!("\\u{{{:x}}}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}

fn php(request: &Request) -> String {
    let path_of = |path: &Path| php_text(&path.display().to_string());
    let body = match &request.body {
        Body::Text(text) if text.is_empty() => String::new(),
        Body::Text(text) => php_text(text),
        Body::File(path) => format!("file_get_contents({})", path_of(path)),
        Body::Form { .. } => {
            let pieces = request.body.pieces().into_iter().map(|piece| match piece {
                Piece::Text(text) => php_text(&text),
                Piece::File(path) => format!("file_get_contents({})", path_of(&path)),
            });
            pieces.collect::<Vec<_>>().join("\n        . ")
        }
    };
    let body = if body.is_empty() { body } else { format!("    CURLOPT_POSTFIELDS => {body},\n") };
    let head = if request.method == "HEAD" { "    CURLOPT_NOBODY => true,\n" } else { "" };
    let kind = form_type(request).map(|mime| format!("        {},\n", php_text(&format!("Content-Type: {mime}"))));
    let lines: String = kind.into_iter().chain(headers(request).map(|(k, v)| format!("        {},\n", php_text(&format!("{k}: {v}"))))).collect();
    let lines = if lines.is_empty() { lines } else { format!("    CURLOPT_HTTPHEADER => [\n{lines}    ],\n") };
    format!(
        "<?php\n\n$curl = curl_init({});\ncurl_setopt_array($curl, [\n    CURLOPT_CUSTOMREQUEST => {},\n    CURLOPT_RETURNTRANSFER => true,\n{head}{lines}{body}]);\n$response = curl_exec($curl);\nif ($response === false) {{\n    throw new RuntimeException(curl_error($curl));\n}}\necho curl_getinfo($curl, CURLINFO_RESPONSE_CODE), ' ', $response, \"\\n\";\n",
        php_text(&address(request)),
        php_text(&request.method),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRICKY: &str = "{\"名\": \"it's \\\"$HOME\\\"\"}\n";

    fn text(url: &str) -> Request {
        Request { method: "POST".into(), url: format!("{url}/下单?q=a b"), headers: vec![("X-Note".into(), "it's \"$5\" \\n".into()), ("Content-Length".into(), "1".into())], body: TRICKY.into() }
    }

    fn form(url: &str, file: &Path) -> Request {
        let part = |name: &str, content, mime: &str| Part { name: name.into(), content, mime: mime.into() };
        let parts = vec![part("n", Piece::Text("茶 \"1\"".into()), ""), part("f", Piece::File(file.into()), "text/plain")];
        Request { method: "POST".into(), url: url.into(), headers: vec![("Content-Type".into(), "multipart/form-data; boundary=BB".into())], body: Body::Form { boundary: "BB".into(), parts } }
    }

    #[test]
    fn rust_code() {
        assert_eq!(
            rust(&text("http://127.0.0.1:1")),
            r##"// Cargo.toml: reqwest = { version = "0.12", features = ["blocking"] }
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let response = reqwest::blocking::Client::new()
        .request("POST".parse()?, "http://127.0.0.1:1/%E4%B8%8B%E5%8D%95?q=a%20b")
        .header("X-Note", "it's \"$5\" \\n")
        .body(r#"{"名": "it's \"$HOME\""}
"#)
        .send()?;
    println!("{}", response.status());
    println!("{}", response.text()?);
    Ok(())
}
"##
        );
        assert_eq!(
            rust(&form("http://127.0.0.1:1/", Path::new("/a.txt"))),
            r##"// Cargo.toml: reqwest = { version = "0.12", features = ["blocking", "multipart"] }
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use reqwest::blocking::multipart::{Form, Part};
    let form = Form::new()
        .part("n", Part::text(r#"茶 "1""#))
        .part("f", Part::file("/a.txt")?.mime_str("text/plain")?);
    let response = reqwest::blocking::Client::new()
        .request("POST".parse()?, "http://127.0.0.1:1/")
        .multipart(form)
        .send()?;
    println!("{}", response.status());
    println!("{}", response.text()?);
    Ok(())
}
"##
        );
    }

    #[test]
    fn php_code() {
        assert_eq!(php_text("a'\\$"), r"'a\'\\$'");
        assert_eq!(php_text("a\r\n\"$x\\"), r#""a\r\n\"\$x\\""#);
        assert_eq!(
            php(&text("http://127.0.0.1:1")),
            r#"<?php

$curl = curl_init('http://127.0.0.1:1/%E4%B8%8B%E5%8D%95?q=a%20b');
curl_setopt_array($curl, [
    CURLOPT_CUSTOMREQUEST => 'POST',
    CURLOPT_RETURNTRANSFER => true,
    CURLOPT_HTTPHEADER => [
        'X-Note: it\'s "$5" \\n',
    ],
    CURLOPT_POSTFIELDS => '{"名": "it\'s \\"$HOME\\""}
',
]);
$response = curl_exec($curl);
if ($response === false) {
    throw new RuntimeException(curl_error($curl));
}
echo curl_getinfo($curl, CURLINFO_RESPONSE_CODE), ' ', $response, "\n";
"#
        );
    }

    /// 真的编译并运行生成的 Java，看服务端收到的对不对；没有装 Java 11 以上时跳过。
    #[test]
    fn java_code_runs() {
        use std::process::Command;
        let version = Command::new("java").arg("--version").output();
        if !version.is_ok_and(|out| out.status.success()) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("roundtrip-java-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (source, file) = (dir.join("Main.java"), dir.join("a.txt"));
        std::fs::write(&file, "文件\n").unwrap();
        let (url, seen) = crate::demo::script(vec![(200, "one".into()), (200, "two".into()), (200, "three".into())]);
        let upload = Request { body: Body::File(file.clone()), ..text(&url) };
        let form = form(&url, &file);
        let sent = form.body.pieces().into_iter().map(|p| match p {
            Piece::Text(text) => text,
            Piece::File(_) => "文件\n".into(),
        });
        let sent = sent.collect::<String>();
        for (request, reply, body) in [(text(&url), "200 one", TRICKY), (upload, "200 two", "文件\n"), (form, "200 three", sent.as_str())] {
            std::fs::write(&source, java(&request)).unwrap();
            let out = Command::new("java").arg("-Dfile.encoding=UTF-8").arg(&source).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), reply, "{}", String::from_utf8_lossy(&out.stderr));
            let got = seen.recv().unwrap();
            assert_eq!(got.split_once("\r\n\r\n").unwrap().1, body);
            if let Body::Form { .. } = request.body {
                assert!(got.contains("Content-Type: multipart/form-data; boundary=BB\r\n"), "{got}");
            } else {
                assert!(got.starts_with("POST /%E4%B8%8B%E5%8D%95?q=a%20b ") && got.contains("X-Note: it's \"$5\" \\n\r\n"), "{got}");
            }
        }
        std::fs::remove_dir_all(dir).ok();
    }
}
