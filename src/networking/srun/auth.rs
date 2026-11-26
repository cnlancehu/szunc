use anyhow::Result;

use super::{
    N, TYPE, info,
    utils::{hmac_md5_hex, sha1_hex},
};

pub(super) struct LoginParams {
    pub(super) password_proof: String,
    pub(super) encoded_user_info: String,
    pub(super) checksum: String,
}

pub(super) fn build_login_params(
    username: &str,
    password: &str,
    ip: &str,
    challenge: &str,
    ac_id: &str,
) -> Result<LoginParams> {
    let hmd5 = hmac_md5_hex(password, challenge)?;

    let encoded_user_info =
        info::encode_user_info(username, password, ip, ac_id, challenge)?;

    let checksum_source = [
        challenge,
        username,
        challenge,
        &hmd5,
        challenge,
        ac_id,
        challenge,
        ip,
        challenge,
        N,
        challenge,
        TYPE,
        challenge,
        &encoded_user_info,
    ]
    .concat();

    let checksum = sha1_hex(checksum_source.as_bytes());

    Ok(LoginParams {
        password_proof: format!("{{MD5}}{hmd5}"),
        encoded_user_info,
        checksum,
    })
}
