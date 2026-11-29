//! 外部同步端点共用的来源选择；鉴权由调用方先完成。

use crate::core::{
    error::AppError,
    models::LyricSource,
};

pub fn parse_external_source(query: Option<&str>) -> Result<Option<LyricSource>, AppError> {
    let mut source = None;
    for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if key != "source" {
            continue;
        }
        source = Some(match value.as_ref() {
            "ttml-hub" => LyricSource::TtmlHub,
            "am-lyrics" => LyricSource::AmLyrics,
            _ => {
                return Err(AppError::BadRequest(
                    "'source' must be either 'ttml-hub' or 'am-lyrics'.".into(),
                ));
            }
        });
    }
    Ok(source)
}
