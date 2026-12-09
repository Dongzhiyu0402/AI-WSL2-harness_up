//! `route.resolve`（04 §2.6）：只回答"该在哪一边"，不读文件内容、不建目录。
//!
//! `plane=win32` 是**正常结果**，不是错误——后端的职责就是告诉适配器"这个回宿主处理"。
//! 只有路径**非法**（NUL、越界、deny、别的发行版）才返回 `PATH_NOT_ALLOWED` / `BAD_PATH`。

use serde_json::Value;

use execops::path::{classify, Plane};
use proto::{ErrorCode, ErrorData, RouteResolveParams, RouteResolveResult};

use crate::app::App;

pub fn handle(app: &App, params: &Value) -> Result<Value, Box<ErrorData>> {
    let p: RouteResolveParams = serde_json::from_value(params.clone())
        .map_err(|e| invalid(format!("route.resolve params: {e}")))?;

    let route = classify(&p.path, p.cwd.as_deref(), &app.bound_distro, &app.allow)?;

    let (plane, distro, distro_path, allowlist_root, exists) = match route.plane {
        Plane::Distro => {
            let path = route.distro_path.clone().ok_or_else(|| {
                internal("classify returned distro plane without a normalized path")
            })?;
            // 只有 must_exist 才探测；否则保持纯函数（04 §2.6）
            let exists = if p.must_exist {
                Some(path.exists())
            } else {
                None
            };
            (
                "distro".to_string(),
                Some(app.bound_distro.clone()),
                Some(path.to_string_lossy().into_owned()),
                route
                    .allowlist_root
                    .as_ref()
                    .map(|r| r.to_string_lossy().into_owned()),
                exists,
            )
        }
        Plane::Win32 => (
            "win32".to_string(),
            None,
            None,
            None,
            // win32 平面的"存在性"该由宿主回答，我们不去 stat /mnt
            None,
        ),
    };

    let result = RouteResolveResult {
        plane,
        distro,
        distro_path,
        win32_path: route.win32_path.clone(),
        normalized: route.normalized,
        inside_allowlist: route.allowlist_root.is_some(),
        allowlist_root,
        exists,
        reason: None,
    };

    serde_json::to_value(&result).map_err(|e| internal(format!("serialize route.resolve: {e}")))
}

fn invalid(msg: String) -> Box<ErrorData> {
    Box::new(ErrorData::new(ErrorCode::InvalidParams).message(msg))
}

fn internal(msg: impl Into<String>) -> Box<ErrorData> {
    Box::new(ErrorData::new(ErrorCode::Internal).message(msg.into()))
}
