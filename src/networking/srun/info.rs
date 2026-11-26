use anyhow::{Context as _, Result};
use base64::{
    Engine as _,
    alphabet::Alphabet,
    engine::{GeneralPurpose, GeneralPurposeConfig},
};
use serde::Serialize;

use super::{SRUN_BASE64_ALPHA, utils::xencode};

#[derive(Serialize)]
struct UserInfo<'a> {
    username: &'a str,
    password: &'a str,
    ip: &'a str,

    #[serde(rename = "acid")]
    ac_id: &'a str,

    enc_ver: &'static str,
}

pub(super) fn encode_user_info(
    username: &str,
    password: &str,
    ip: &str,
    ac_id: &str,
    challenge: &str,
) -> Result<String> {
    let info = UserInfo {
        username,
        password,
        ip,
        ac_id,
        enc_ver: "srun_bx1",
    };

    let json = serde_json::to_string(&info)?;

    let encoded = xencode(json.as_bytes(), challenge.as_bytes());

    let alpha = Alphabet::new(SRUN_BASE64_ALPHA)
        .context("教工区认证使用的 Base64 字符集无效")?;

    let engine = GeneralPurpose::new(&alpha, GeneralPurposeConfig::new());

    Ok(format!("{{SRBX1}}{}", engine.encode(encoded)))
}
