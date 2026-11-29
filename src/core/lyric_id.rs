use std::{
    fmt,
    str::FromStr,
};

use serde::{
    Deserialize,
    Serialize,
};

use crate::core::{
    error::AppError,
    models::LyricSource,
};

/// 歌词 ID 类型，封装 53 位 JavaScript Safe Integer 安全区间 `(0 ..= 9,007,199,254,740,991)`
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LyricId(u64);

impl LyricId {
    /// 53 位安全整数的最大值: 2^53 - 1 = `9_007_199_254_740_991` (`0x001F_FFFF_FFFF_FFFF`)
    pub const MAX: u64 = 0x001F_FFFF_FFFF_FFFF;

    const MASK: u64 = Self::MAX;
    const MIN: u64 = 0;

    /// 从裸 u64 构造 [`LyricId`]
    ///
    /// # Errors
    /// 如果 u64 不在 `0` 和 `9_007_199_254_740_991` 范围内，将会返回错误
    pub fn from_u64(val: u64) -> Result<Self, AppError> {
        if val <= Self::MAX {
            Ok(Self(val))
        } else {
            Err(AppError::BadRequest(format!(
                "Invalid ID format. Must be an unsigned integer between {} and {}.",
                Self::MIN,
                Self::MAX
            )))
        }
    }

    /// 从裸 u64 按 53 位掩码截断构造
    #[must_use]
    pub const fn from_u64_masked(val: u64) -> Self {
        Self(val & Self::MASK)
    }

    /// 从文件名生成 53 位唯一的 [`LyricId`]
    ///
    /// 采用 FNV-1a 64-bit 哈希并按 53 位掩码截断
    #[expect(clippy::unreadable_literal)]
    pub fn from_filename(filename: &str) -> Self {
        const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
        const FNV_PRIME: u64 = 0x100000001b3;

        let mut hash = FNV_OFFSET_BASIS;
        for byte in filename.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }

        Self::from_u64_masked(hash)
    }

    /// 从私库文件名生成 [`LyricId`]：哈希输入加 `private:` 前缀，与公库命名空间隔离
    ///
    /// 采用与 [`LyricId::from_filename`] 相同的 FNV-1a 算法，仅输入不同
    #[must_use]
    pub fn from_private_filename(filename: &str) -> Self {
        Self::from_source_filename(LyricSource::Private, filename)
    }

    /// 从来源与文件名生成 [`LyricId`]，哈希输入为 `<source>:<filename>`
    ///
    /// 已有 amll-db 行仍使用 [`LyricId::from_filename`]，保留历史 ID
    #[must_use]
    pub fn from_source_filename(source: LyricSource, filename: &str) -> Self {
        Self::from_filename(&format!("{}:{filename}", source.as_str()))
    }

    /// 从字符串解析并校验 53 位边界
    pub fn parse(s: &str) -> Result<Self, AppError> {
        s.parse::<u64>().map_or_else(
            |_| {
                Err(AppError::BadRequest(format!(
                    "Invalid ID format. Must be an unsigned integer between {} and {}.",
                    Self::MIN,
                    Self::MAX
                )))
            },
            Self::from_u64,
        )
    }

    /// 获取底层的 u64 原始数值
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl From<LyricId> for u64 {
    fn from(id: LyricId) -> Self {
        id.0
    }
}

impl fmt::Display for LyricId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for LyricId {
    type Err = AppError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[cfg(test)]
#[path = "lyric_id_tests.rs"]
mod tests;
