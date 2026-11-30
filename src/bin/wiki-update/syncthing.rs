use anyhow::{Context, Result, anyhow, bail};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use regex::Regex;
use serde::de::DeserializeOwned;
use std::fs;
use std::path::Path;
use std::time::Duration;

const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
const FORM: &AsciiSet = &UNRESERVED.remove(b' ');
const TIMEOUT: Duration = Duration::from_secs(30);
const UNREADABLE_CONFIG: &str =
    "Syncthing 설정을 읽지 못했습니다. gui 주소 127.0.0.1, 포트와 API 키를 확인하십시오.";

pub fn quote(text: &str) -> String {
    utf8_percent_encode(text, UNRESERVED).to_string()
}

fn form(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(k, v)| {
            let encode = |s: &str| utf8_percent_encode(s, FORM).to_string().replace(' ', "+");
            format!("{}={}", encode(k), encode(v))
        })
        .collect::<Vec<_>>()
        .join("&")
}

pub enum Method {
    Get,
    Post,
}

pub struct Syncthing {
    port: u16,
    key: String,
    tls: bool,
    agent: ureq::Agent,
}

impl Syncthing {
    pub fn load(config: &Path) -> Result<Syncthing> {
        let text = fs::read_to_string(config).context(UNREADABLE_CONFIG)?;
        let doc = roxmltree::Document::parse(&text).context(UNREADABLE_CONFIG)?;
        let gui = doc
            .root_element()
            .children()
            .find(|n| n.has_tag_name("gui"));
        let child_text = |name: &str| {
            gui.and_then(|g| g.children().find(|n| n.has_tag_name(name)))
                .map(|n| n.text().unwrap_or("").to_owned())
        };
        let address = child_text("address").unwrap_or_default();
        let port = Regex::new(r"^127\.0\.0\.1:([0-9]+)$")
            .expect("fixed pattern")
            .captures(&address)
            .and_then(|c| c[1].parse::<u16>().ok())
            .filter(|p| *p > 0);
        let key = child_text("apikey").filter(|k| !k.is_empty());
        let (Some(port), Some(key)) = (port, key) else {
            bail!(UNREADABLE_CONFIG);
        };
        let tls = gui.and_then(|g| g.attribute("tls")) == Some("true");
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Syncthing {
            port,
            key,
            tls,
            agent,
        })
    }

    fn unreadable(&self, cause: impl std::fmt::Display) -> anyhow::Error {
        let hint = if self.tls {
            " GUI의 HTTPS 사용을 끄십시오. 주소가 127.0.0.1이라 기기 밖으로 나가지 않습니다."
        } else {
            ""
        };
        anyhow!(
            "Syncthing 응답을 읽지 못했습니다. 이 기기의 서비스와 GUI 설정을 확인하십시오.{hint} 원인: {cause}"
        )
    }

    pub fn request_raw(
        &self,
        path: &str,
        method: Method,
        params: &[(&str, &str)],
    ) -> Result<Vec<u8>> {
        let scheme = if self.tls { "https" } else { "http" };
        let url = format!(
            "{scheme}://127.0.0.1:{}/rest/{path}?{}",
            self.port,
            form(params)
        );
        let sent = match method {
            Method::Get => self.agent.get(&url).header("X-API-Key", &self.key).call(),
            Method::Post => self
                .agent
                .post(&url)
                .header("X-API-Key", &self.key)
                .send_empty(),
        };
        let mut response = sent.map_err(|e| self.unreadable(e))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            bail!("Syncthing {path} 요청이 실패했습니다({status}). 폴더 ID와 키를 확인하십시오.");
        }
        response
            .body_mut()
            .read_to_vec()
            .map_err(|e| self.unreadable(e))
    }

    pub fn request<T: DeserializeOwned>(&self, path: &str, params: &[(&str, &str)]) -> Result<T> {
        let data = self.request_raw(path, Method::Get, params)?;
        serde_json::from_slice(&data).map_err(|e| self.unreadable(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_python_quote_and_urlencode() {
        assert_eq!(quote("llm wiki/한"), "llm%20wiki%2F%ED%95%9C");
        assert_eq!(
            form(&[("folder", "a b"), ("file", "wiki/x~.md")]),
            "folder=a+b&file=wiki%2Fx~.md"
        );
    }
}
