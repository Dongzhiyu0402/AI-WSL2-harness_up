//! 方法集（op 枚举）—— 04 §2.1。
//!
//! 为什么必须是**显式枚举**，而不是 `match method { ... _ => Ok(json!({})) }`：
//! 后者能编译、能跑、不报错，只在集成时暴露。未知 method 会被静默吞掉，
//! 调用方以为成功了。所以规格点名禁止三种写法：
//!   ① 返回 `{"result":{}}`；
//!   ② 把未知 method 当 `exec` 执行；
//!   ③ 靠 `match` 默认分支吞掉。
//!
//! 两条同源的硬要求：
//! - **`method` 大小写敏感**（`Exec` ≠ `exec`）。别用大小写不敏感去"容错"，
//!   那会让 typo 静默变成另一种语义。
//! - **未实现的方法也算未知**：M1-T0 只有 `hello` / `exec`，其余一律回
//!   `METHOD_NOT_FOUND`（-32601），**不许假成功**。`reason` 用 `not_implemented_in_t0`
//!   与"根本不存在的 method"区分开，方便定位。

use crate::errors::{ErrorCode, ErrorData, Reason};

/// 协议里出现过的全部 method。**只增不改不删**（D16）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Hello,
    Exec,
    RouteResolve,
    SessionOpen,
    SessionClose,
    Ping,
    FsRead,
    FsWrite,
    FsList,
}

impl Method {
    /// 全部 method，用于遍历与测试。
    pub const ALL: &'static [Method] = &[
        Method::Hello,
        Method::Exec,
        Method::RouteResolve,
        Method::SessionOpen,
        Method::SessionClose,
        Method::Ping,
        Method::FsRead,
        Method::FsWrite,
        Method::FsList,
    ];

    /// 线上用的字符串名。
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Hello => "hello",
            Method::Exec => "exec",
            Method::RouteResolve => "route.resolve",
            Method::SessionOpen => "session.open",
            Method::SessionClose => "session.close",
            Method::Ping => "ping",
            Method::FsRead => "fs.read",
            Method::FsWrite => "fs.write",
            Method::FsList => "fs.list",
        }
    }

    /// **大小写敏感**的解析。未知（含大小写变体）返回 `None`。
    pub fn parse(raw: &str) -> Option<Method> {
        Method::ALL.iter().copied().find(|m| m.as_str() == raw)
    }

    /// 本构建**真的实现**了哪些 method。
    ///
    /// M1-T1c 段：`hello` / `exec` / `route.resolve` / `fs.read` / `fs.list` / `fs.write`。
    /// 其中 `fs.write` **只支持 `atomic` 模式**——`stream` 模式会明确回 `UNSUPPORTED`，
    /// 不会出现在能力清单里（能力清单只到 op 粒度，模式粒度写在 04 §2.4）。
    /// `session.*` 仍未实现——未实现的一律按未知处理（回 `METHOD_NOT_FOUND`），**不许假成功**。
    pub fn implemented(self) -> bool {
        matches!(
            self,
            Method::Hello
                | Method::Exec
                | Method::RouteResolve
                | Method::FsRead
                | Method::FsList
                | Method::FsWrite
        )
    }

    /// 是否是**业务 op**（04 §2.1 把 `hello` 与 `session.*` 归为生命周期）。
    ///
    /// `hello.capabilities` 只列业务 op：把 `hello` 也列进去会让"能力清单"与
    /// "能调的业务接口"变成两个概念，适配器据此做分流时会多一次特判。
    pub fn is_business_op(self) -> bool {
        matches!(
            self,
            Method::Exec | Method::RouteResolve | Method::FsRead | Method::FsWrite | Method::FsList
        )
    }
}

/// 构造 `METHOD_NOT_FOUND` 错误。
///
/// - 根本不存在的 method：`reason` 留空（调用方自己看 `detail.field` 里的原字符串）；
/// - 存在但 T0 未实现：`reason = not_implemented_in_t0`。
///
/// **两种都必须带 `detail.field` = 收到的原字符串**，否则定位不到是谁在调不存在的 op。
pub fn method_not_found(raw: &str) -> ErrorData {
    let base = ErrorData::new(ErrorCode::MethodNotFound).field(raw);
    match Method::parse(raw) {
        Some(m) if !m.implemented() => base
            .reason(Reason::NotImplementedInT0)
            .message(format!("method `{}` is not implemented yet", raw)),
        _ => base.message(format!("unknown method `{}`", raw)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_methods_parse() {
        assert_eq!(Method::parse("hello"), Some(Method::Hello));
        assert_eq!(Method::parse("exec"), Some(Method::Exec));
        assert_eq!(Method::parse("fs.read"), Some(Method::FsRead));
        assert_eq!(Method::parse("route.resolve"), Some(Method::RouteResolve));
    }

    #[test]
    fn method_names_are_case_sensitive() {
        // `Exec` ≠ `exec`：不许用大小写不敏感去"容错"，那会让 typo 静默变成另一种语义
        assert_eq!(Method::parse("Exec"), None);
        assert_eq!(Method::parse("HELLO"), None);
        assert_eq!(Method::parse("FS.READ"), None);
    }

    #[test]
    fn unknown_method_is_none() {
        assert_eq!(Method::parse("definitely.not.a.method"), None);
        assert_eq!(Method::parse(""), None);
    }

    #[test]
    fn capabilities_list_covers_every_implemented_business_op() {
        // 这条断言的作用：`hello.capabilities` 从这两个谓词算出来，
        // 所以"实现了但没登记"与"登记了但没实现"都在这里被钉死。
        let listed: Vec<&str> = Method::ALL
            .iter()
            .copied()
            .filter(|m| m.is_business_op() && m.implemented())
            .map(|m| m.as_str())
            .collect();
        // **顺序不构成契约**：清单顺序由 `Method::ALL` 的声明顺序决定，
        // 把它钉死在测试里，只会让"调整枚举顺序"这种无害改动变红。
        // 要钉的是**集合**：多一个（实现了没登记）或少一个（登记了没实现）都必须红。
        let mut got = listed.clone();
        got.sort_unstable();
        let mut want = vec!["exec", "route.resolve", "fs.read", "fs.list", "fs.write"];
        want.sort_unstable();
        assert_eq!(got, want, "hello.capabilities 的集合必须正好是这五个");
        // session.* 还是未实现 → 不许出现在能力清单里
        assert!(!Method::SessionOpen.is_business_op());
        assert!(!Method::SessionOpen.implemented());
    }

    #[test]
    fn hello_is_not_a_business_op() {
        assert!(!Method::Hello.is_business_op());
        assert!(!Method::SessionOpen.is_business_op());
    }

    #[test]
    fn implemented_set_matches_the_shipped_ops() {
        // 这段改动的意义：`hello.capabilities` 必须与这里一致，否则适配器会以为
        // 某个 op 能用（多登记）或不能用（少登记）。
        for m in Method::ALL.iter().copied() {
            let expected = matches!(
                m,
                Method::Hello
                    | Method::Exec
                    | Method::RouteResolve
                    | Method::FsRead
                    | Method::FsList
                    | Method::FsWrite
            );
            assert_eq!(m.implemented(), expected, "{}", m.as_str());
        }
        // 明确写死"仍未实现"的那些，避免哪天顺手把它们标成已实现
        assert!(!Method::SessionOpen.is_business_op());
        assert!(!Method::SessionOpen.implemented(), "session.* 仍未实现");
        assert!(!Method::Ping.implemented(), "ping 仍未实现");
    }

    #[test]
    fn unimplemented_method_still_returns_method_not_found() {
        // 未实现 ≠ 假成功：必须回 METHOD_NOT_FOUND，且 reason 标明是 T0 未实现
        let e = method_not_found("session.open");
        assert_eq!(e.err, "METHOD_NOT_FOUND");
        assert_eq!(e.reason, Some(Reason::NotImplementedInT0));
        assert_eq!(e.detail.field.as_deref(), Some("session.open"));
    }

    #[test]
    fn truly_unknown_method_carries_raw_string() {
        let e = method_not_found("Exec");
        assert_eq!(e.err, "METHOD_NOT_FOUND");
        assert_eq!(e.reason, None);
        // 原字符串必须留着，否则定位不到是谁在调不存在的 op
        assert_eq!(e.detail.field.as_deref(), Some("Exec"));
    }

    #[test]
    fn all_names_round_trip() {
        for m in Method::ALL.iter().copied() {
            assert_eq!(Method::parse(m.as_str()), Some(m));
        }
    }
}
