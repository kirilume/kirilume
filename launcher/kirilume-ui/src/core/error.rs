use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("数据文件损坏: {0}")]
    Json(#[from] serde_json::Error),
    #[error("未找到: {0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("未识别到可启动的游戏: {0}")]
    NotAGame(String),
}

impl CoreError {
    pub fn not_found(what: impl Into<String>) -> Self {
        Self::NotFound(what.into())
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::Invalid(msg.into())
    }

    pub fn not_a_game(path: &Path) -> Self {
        Self::NotAGame(path.display().to_string())
    }
}
