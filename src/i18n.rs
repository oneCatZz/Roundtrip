//! 界面语言。中文原文就是键；没有译文时显示原文。

use crate::store::Lang;
use gpui_kit::SharedString;
use std::{
    collections::HashMap,
    sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering},
    },
};

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set(lang: Lang) {
    ENGLISH.store(lang == Lang::En, Ordering::Relaxed);
}

static TABLE: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| EN.lines().filter_map(|l| l.split_once('=')).collect());

/// 固定文案。
pub fn t(text: &'static str) -> SharedString {
    if ENGLISH.load(Ordering::Relaxed) { TABLE.get(text).copied().unwrap_or(text).into() } else { text.into() }
}

/// 带 `{}` 的文案，依次填入参数。
pub fn tf(text: &'static str, args: &[&str]) -> String {
    let mut out = String::new();
    let mut args = args.iter();
    for (i, part) in t(text).split("{}").enumerate() {
        if i > 0 {
            out.push_str(args.next().unwrap_or(&""));
        }
        out.push_str(part);
    }
    out
}

/// 底层返回的提示：先找整句，再按带 `{}` 的句式匹配。
pub fn tr(text: &str) -> String {
    if !ENGLISH.load(Ordering::Relaxed) {
        return text.into();
    }
    if let Some(found) = TABLE.get(text) {
        return found.to_string();
    }
    for (pattern, target) in TABLE.iter().filter(|(k, _)| k.contains("{}")) {
        if let Some(args) = capture(pattern, text) {
            let mut out = String::new();
            for (i, part) in target.split("{}").enumerate() {
                if i > 0 {
                    out += &tr(args.get(i - 1).copied().unwrap_or_default());
                }
                out += part;
            }
            return out;
        }
    }
    text.into()
}

fn capture<'a>(pattern: &str, text: &'a str) -> Option<Vec<&'a str>> {
    let mut parts = pattern.split("{}");
    let mut rest = text.strip_prefix(parts.next()?)?;
    let mut out = vec![];
    let parts: Vec<_> = parts.collect();
    for (i, part) in parts.iter().enumerate() {
        let at = if i + 1 == parts.len() { rest.strip_suffix(part)?.len() } else { rest.find(part)? };
        out.push(&rest[..at]);
        rest = &rest[at + part.len()..];
    }
    Some(out)
}

const EN: &str = include_str!("en.txt");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert_eq!(capture("连不上 {}（{}）", "连不上 a:1（超时）"), Some(vec!["a:1", "超时"]));
        assert_eq!(capture("连不上 {}（{}）", "连上了"), None);
        for line in EN.lines().filter(|l| !l.is_empty()) {
            let (k, v) = line.split_once('=').expect(line);
            assert_eq!(k.matches("{}").count(), v.matches("{}").count(), "{line}");
        }
    }

    /// 界面代码里每一处 t("…") 都要有译文。
    #[test]
    fn everything_is_translated() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut missing = vec![];
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let source = std::fs::read_to_string(entry.path()).unwrap();
            if entry.file_name() == "i18n.rs" {
                continue;
            }
            for call in ["t(\"", "tf(\""] {
                for (at, _) in source.match_indices(call) {
                    let before = source[..at].chars().next_back().unwrap_or(' ');
                    if before.is_alphanumeric() || before == '_' || before == '.' {
                        continue;
                    }
                    let text = source[at + call.len()..].split('"').next().unwrap();
                    if text.chars().any(|c| c as u32 > 0x2e80) && !TABLE.contains_key(text) {
                        missing.push(text.to_string());
                    }
                }
            }
        }
        assert!(missing.is_empty(), "缺译文：\n{}", missing.join("\n"));
    }
}
