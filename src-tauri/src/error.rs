//! 统一错误类型。所有 `#[tauri::command]` 返回 `Result<T, Error>`，
//! Error 实现 `Serialize` 以便前端拿到结构化错误（而不是一串英文 panic 文本）。

use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("源执行超时（{0} ms）")]
    Timeout(u64),

    #[error("源进程已退出：{0}")]
    ProcessGone(String),

    #[error("源进程启动失败：{0}")]
    Spawn(String),

    #[error("协议错误：{0}")]
    Protocol(String),

    #[error("源内部异常：{0}")]
    Remote(String),

    #[error("该源不支持 {0} 操作")]
    Unsupported(String),

    #[error("参数非法：{0}")]
    BadParams(String),

    #[error("配置解析失败：{0}")]
    Config(String),

    #[error("网络错误：{0}")]
    Net(String),

    #[error("播放器错误：{0}")]
    Player(String),

    #[error("找不到：{0}")]
    NotFound(String),

    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),

    #[error("序列化错误：{0}")]
    Json(#[from] serde_json::Error),

    #[error("内部错误：{0}")]
    Internal(String),
}

impl Error {
    /// 供前端做分支处理的稳定错误码。
    pub fn code(&self) -> &'static str {
        match self {
            Error::Timeout(_) => "TIMEOUT",
            Error::ProcessGone(_) => "PROCESS_GONE",
            Error::Spawn(_) => "SPAWN",
            Error::Protocol(_) => "PROTOCOL",
            Error::Remote(_) => "SPIDER_THROW",
            Error::Unsupported(_) => "UNSUPPORTED",
            Error::BadParams(_) => "BAD_PARAMS",
            Error::Config(_) => "CONFIG",
            Error::Net(_) => "NET",
            Error::Player(_) => "PLAYER",
            Error::NotFound(_) => "NOT_FOUND",
            Error::Io(_) => "IO",
            Error::Json(_) => "JSON",
            Error::Internal(_) => "INTERNAL",
        }
    }
}

// 手写 Serialize：前端拿到 {code, message} 而非字符串。
// 注意：这里必须写完整路径 std::result::Result，
// 否则会被本模块下方的 `pub type Result<T>` 别名遮蔽，导致泛型参数数量不匹配。
impl Serialize for Error {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut st = serializer.serialize_struct("Error", 2)?;
        st.serialize_field("code", self.code())?;
        // 用 to_string() 拿到 Display 文案；不使用 ? 传播序列化错误之外的东西
        let msg = self.to_string();
        st.serialize_field("message", &msg)?;
        st.end()
    }
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        Error::Net(e.to_string())
    }
}
