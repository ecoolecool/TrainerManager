//! QuickJS 插件宿主：加载 `plugins/*.js`，注入 `pf` 对象
//! （`pf.call(api, payloadJson) -> resultJson`、`pf.version`、`console.log`）。
//! 整个宿主跑在专属线程：插件里的网络/文件操作阻塞该线程，绝不碰 UI 线程。
//! 插件调用一律按 `Tier::Plugin` 权限分发（默认拒绝危险方法）。
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rquickjs::{Context, Function, Object, Runtime};

use tm_core::plugin_api::Tier;

use crate::host::{call_json, HostCtx};

#[derive(Clone, Debug)]
pub struct PluginInfo {
    pub name: String,
    pub path: PathBuf,
}

/// 发现插件：plugins/ 下的 `*.js`，按文件名排序。
pub fn discover(dir: &Path) -> Vec<PluginInfo> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PluginInfo> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().map(|e| e == "js").unwrap_or(false))
        .map(|p| PluginInfo {
            name: p
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            path: p,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 运行全部插件（单 Runtime + Context，逐个求值）。
/// 返回 (插件名, 日志)：日志含 console.log 输出与异常信息。
pub fn run_all(host: Arc<Mutex<HostCtx>>, plugins: &[PluginInfo]) -> Vec<(String, String)> {
    let mut results = Vec::new();
    let runtime = match Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            for p in plugins {
                results.push((p.name.clone(), format!("运行时创建失败: {e}")));
            }
            return results;
        }
    };
    let ctx = match Context::full(&runtime) {
        Ok(c) => c,
        Err(e) => {
            for p in plugins {
                results.push((p.name.clone(), format!("上下文创建失败: {e}")));
            }
            return results;
        }
    };

    ctx.with(|ctx| {
        let globals = ctx.globals();

        // pf.call：插件 → 宿主同步调用（权限按 Plugin 级）
        let host2 = Arc::clone(&host);
        let pf_call = Function::new(
            ctx.clone(),
            move |api: String, payload: String| -> String {
                let st = host2.lock().unwrap();
                call_json(&st, Tier::Plugin, &api, &payload)
            },
        );
        let pf = Object::new(ctx.clone()).ok();
        if let Some(pf) = pf {
            let _ = pf.set("call", pf_call);
            let _ = pf.set("version", env!("CARGO_PKG_VERSION"));
            let _ = globals.set("pf", pf);
        }

        // console.log → 每插件日志缓冲
        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let logs2 = Arc::clone(&logs);
        let log_fn = Function::new(ctx.clone(), move |msg: String| {
            logs2.lock().unwrap().push(msg);
        });
        let console = Object::new(ctx.clone()).ok();
        if let Some(console) = console {
            let _ = console.set("log", log_fn);
            let _ = globals.set("console", console);
        }

        for p in plugins {
            logs.lock().unwrap().clear();
            let Ok(code) = std::fs::read_to_string(&p.path) else {
                results.push((p.name.clone(), "读取失败".to_string()));
                continue;
            };
            // 用 JS 层 try/catch 包装：异常消息经全局变量取回，
            // 不依赖 rquickjs 错误类型的 Display 差异。
            let wrapped = format!(
                "var __pf_err = \"\";\ntry {{\n{code}\n}} catch (e) {{\n  __pf_err = (e && e.message) ? e.message : String(e);\n}}\n"
            );
            let _ = ctx.eval::<(), _>(wrapped.as_str());
            let js_err: String = ctx
                .globals()
                .get::<_, String>("__pf_err")
                .unwrap_or_default();
            let mut text = logs.lock().unwrap().join("\n");
            if !js_err.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&format!("异常: {js_err}"));
            }
            results.push((p.name.clone(), text));
        }
    });

    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use tm_core::config::Theme;

    fn test_ctx(dir: &Path) -> HostCtx {
        struct Mock;
        impl tm_core::plugin_api::Fetcher for Mock {
            fn get_text(&self, _u: &str) -> Result<String, tm_core::plugin_api::FetchError> {
                Err(tm_core::plugin_api::FetchError::Network("offline".into()))
            }
            fn get_bytes(&self, _u: &str) -> Result<Vec<u8>, tm_core::plugin_api::FetchError> {
                Err(tm_core::plugin_api::FetchError::Network("offline".into()))
            }
        }
        HostCtx {
            root: dir.to_path_buf(),
            data_dir: dir.join("data"),
            plugins_dir: dir.join("plugins"),
            writable: true,
            theme: Theme::System,
            trainer_dir: None,
            install_dirs: vec![],
            rows: vec![],
            steam_installed_count: 0,
            epic_names: vec![],
            custom_dirs: vec![],
            plugins: vec![],
            fetcher: Arc::new(Mock),
        }
    }

    #[test]
    fn discover_sorts_js_only() {
        let dir = std::env::temp_dir().join("tm_plugins_test1");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.js"), "// b").unwrap();
        std::fs::write(dir.join("a.js"), "// a").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let found = discover(&dir);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "a");
        assert_eq!(found[1].name, "b");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn run_plugin_can_call_host_and_get_denied() {
        let dir = std::env::temp_dir().join("tm_plugins_test2");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let js = r#"
console.log("start");
var res = JSON.parse(pf.call("HostInfo", "{}"));
console.log("writable=" + res.data.writable);
var bad = JSON.parse(pf.call("TrainerRun", "{}"));
console.log("denied=" + bad.error.code);
"#;
        std::fs::write(dir.join("demo.js"), js).unwrap();
        let plugins = discover(&dir);
        let ctx = Arc::new(Mutex::new(test_ctx(&dir)));
        let out = run_all(ctx, &plugins);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "demo");
        assert!(out[0].1.contains("start"));
        assert!(out[0].1.contains("writable=true"));
        assert!(out[0].1.contains("denied=denied"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn run_plugin_exception_is_captured() {
        let dir = std::env::temp_dir().join("tm_plugins_test3");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bad.js"), "throw new Error('boom');").unwrap();
        let plugins = discover(&dir);
        let ctx = Arc::new(Mutex::new(test_ctx(&dir)));
        let out = run_all(ctx, &plugins);
        assert!(out[0].1.contains("boom"));
        std::fs::remove_dir_all(&dir).ok();
    }
}