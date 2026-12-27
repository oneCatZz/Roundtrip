//! 把批量测试的结果导出成 JUnit XML（给持续集成用）或 CSV（给表格软件用）。

use crate::{
    app::{Roundtrip, RunResult},
    i18n::{t, tf, tr},
    shell::{toast, toast_with},
};
use gpui_kit::{component::*, *};

struct Case<'a> {
    folder: &'a str,
    name: &'a str,
    badge: &'a str,
    result: &'a RunResult,
}

/// XML 里不能直接写的字符；控制字符 XML 不认，换成空格。
fn xml(text: &str) -> String {
    text.chars().fold(String::new(), |mut out, c| {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
        out
    })
}

fn junit(cases: &[Case], env: &str) -> String {
    let total = |cases: &[&Case]| {
        let failed = cases.iter().filter(|c| c.result.problem.is_some()).count();
        format!("tests=\"{}\" failures=\"{failed}\" time=\"{:.3}\"", cases.len(), cases.iter().map(|c| c.result.total.as_secs_f64()).sum::<f64>())
    };
    let mut folders: Vec<&str> = vec![];
    for case in cases {
        if !folders.contains(&case.folder) {
            folders.push(case.folder);
        }
    }
    let mut out = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"{}\" {}>\n", xml(env), total(&cases.iter().collect::<Vec<_>>()));
    for folder in folders {
        let list: Vec<&Case> = cases.iter().filter(|c| c.folder == folder).collect();
        let suite = xml(if folder.is_empty() { "Roundtrip" } else { folder });
        out += &format!("  <testsuite name=\"{suite}\" {}>\n", total(&list));
        for case in list {
            out += &format!("    <testcase classname=\"{suite}\" name=\"{}\" time=\"{:.3}\"", xml(&format!("{} {}", case.badge, case.name)), case.result.total.as_secs_f64());
            out += &match &case.result.problem {
                Some(why) => format!(">\n      <failure message=\"{}\"/>\n    </testcase>\n", xml(&tr(why))),
                None => "/>\n".into(),
            };
        }
        out += "  </testsuite>\n";
    }
    out + "</testsuites>\n"
}

fn csv(cases: &[Case]) -> String {
    let cell = |text: &str| {
        // 表格软件会把这几个开头的当成公式
        let text = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{text}") } else { text.into() };
        format!("\"{}\"", text.replace('"', "\"\""))
    };
    let row = |cells: Vec<String>| cells.iter().map(|text| cell(text)).collect::<Vec<_>>().join(",") + "\r\n";
    let titles = [t("分组"), t("名称"), t("方法"), t("结果"), t("通过的规则"), t("全部规则"), t("耗时（毫秒）"), t("重试次数"), t("原因")];
    // 有 BOM，Excel 才认得出中文
    let mut out = String::from("\u{feff}") + &row(titles.iter().map(|title| title.to_string()).collect());
    for Case { folder, name, badge, result } in cases {
        let state = if result.problem.is_none() { t("通过") } else { t("失败") };
        out += &row(vec![
            folder.to_string(),
            name.to_string(),
            badge.to_string(),
            state.to_string(),
            result.passed.to_string(),
            result.count.to_string(),
            result.total.as_millis().to_string(),
            result.retried.to_string(),
            result.problem.as_deref().map(tr).unwrap_or_default(),
        ]);
    }
    out
}

impl Roundtrip {
    /// 选一个位置，存下现在列出来的测试结果。
    pub fn export_tests(&mut self, table: bool, window: &mut Window, cx: &mut Context<Self>) {
        let cases: Vec<Case> = self
            .scoped()
            .into_iter()
            .filter_map(|(id, e)| Some(Case { folder: &e.folder, name: &e.name, badge: e.badge(), result: self.runner.results.get(&id)? }))
            .collect();
        let env = self.ws.envs.get(self.env_index()).map(|e| e.name.as_str()).unwrap_or_default();
        let (text, name) = if table { (csv(&cases), "test-results.csv") } else { (junit(&cases, env), "test-results.xml") };
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let path = cx.prompt_for_new_path(&folder, Some(name));
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = path.await else { return };
            let target = path.clone();
            let saved = cx.background_spawn(async move { std::fs::write(&target, text) }).await;
            cx.update(|window, cx| match saved {
                Ok(()) => {
                    let shown = path.display().to_string();
                    let note = toast_with(notification::NotificationType::Success, t("已保存，点击打开所在位置"), Some(shown.into()));
                    window.push_notification(note.on_click(move |_, _, cx| cx.reveal_path(&path)), cx)
                }
                Err(e) => window.push_notification(toast(notification::NotificationType::Error, tf("保存失败：{}", &[&e.to_string()])), cx),
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{prelude::v1::test, time::Duration}; // gpui 也导出了一个 test

    fn result(problem: Option<&str>) -> RunResult {
        RunResult { total: Duration::from_millis(1500), problem: problem.map(str::to_string), passed: 1, count: 2, retried: 1 }
    }

    #[test]
    fn exports_are_escaped() {
        let (good, bad) = (result(None), result(Some("a<b & \"c\"\n\u{1}")));
        let cases = [Case { folder: "店", name: "=1+1", badge: "GET", result: &good }, Case { folder: "", name: "a,\"b\"", badge: "POST", result: &bad }];
        assert_eq!(
            junit(&cases, "开发"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"开发\" tests=\"2\" failures=\"1\" time=\"3.000\">\n  <testsuite name=\"店\" tests=\"1\" failures=\"0\" time=\"1.500\">\n    <testcase classname=\"店\" name=\"GET =1+1\" time=\"1.500\"/>\n  </testsuite>\n  <testsuite name=\"Roundtrip\" tests=\"1\" failures=\"1\" time=\"1.500\">\n    <testcase classname=\"Roundtrip\" name=\"POST a,&quot;b&quot;\" time=\"1.500\">\n      <failure message=\"a&lt;b &amp; &quot;c&quot;&#10; \"/>\n    </testcase>\n  </testsuite>\n</testsuites>\n"
        );
        let table = csv(&cases);
        let rows: Vec<&str> = table.split("\r\n").collect();
        assert!(rows[0].starts_with('\u{feff}') && rows[0].split(',').count() == 9);
        assert!(rows[1].starts_with("\"店\",\"'=1+1\",\"GET\",") && rows[1].ends_with(",\"1\",\"2\",\"1500\",\"1\",\"\""), "{}", rows[1]);
        assert!(rows[2].starts_with("\"\",\"a,\"\"b\"\"\",\"POST\","), "{}", rows[2]);
    }
}
