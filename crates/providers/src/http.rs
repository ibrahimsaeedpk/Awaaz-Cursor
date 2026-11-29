use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use awaaz_core_types::settings::validate_provider_endpoint;
use reqwest::Client;
use reqwest::redirect::Policy;
use url::Url;
use zeroize::{Zeroize, Zeroizing};

use crate::{ProviderError, ProviderResult};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn endpoint(value: &str, allow_private: bool) -> Result<Url, ProviderError> {
    validate_provider_endpoint(value, allow_private).map_err(|_| ProviderError::InvalidEndpoint)?;
    let url = Url::parse(value).map_err(|_| ProviderError::InvalidEndpoint)?;
    if url.query().is_some() || url.fragment().is_some() || url.host_str().is_none() {
        return Err(ProviderError::InvalidEndpoint);
    }
    Ok(url)
}

pub(crate) fn append_path(
    base: &str,
    allow_private: bool,
    segments: &[&str],
) -> Result<Url, ProviderError> {
    let mut url = endpoint(base, allow_private)?;
    url.path_segments_mut()
        .map_err(|_| ProviderError::InvalidEndpoint)?
        .pop_if_empty()
        .extend(segments.iter().copied());
    Ok(url)
}

pub(crate) async fn client_for(url: &Url, allow_private: bool) -> Result<Client, ProviderError> {
    let host = url.host_str().ok_or(ProviderError::InvalidEndpoint)?;
    let port = url
        .port_or_known_default()
        .ok_or(ProviderError::InvalidEndpoint)?;
    let addresses = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| ProviderError::Network)?
        .collect::<Vec<_>>();
    if addresses.is_empty()
        || !addresses
            .iter()
            .all(|address| address_is_allowed(address.ip(), allow_private))
    {
        return Err(ProviderError::InvalidEndpoint);
    }

    Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .resolve_to_addrs(host, &addresses)
        .build()
        .map_err(|_| ProviderError::Network)
}

pub(crate) fn ensure_success(status: reqwest::StatusCode) -> ProviderResult<()> {
    let code = status.as_u16();
    if status.is_success() {
        return Ok(());
    }
    Err(match code {
        402 => ProviderError::PaymentRequired,
        413 => ProviderError::PayloadTooLarge,
        429 => ProviderError::RateLimited,
        _ => ProviderError::Http(code),
    })
}

pub(crate) async fn read_limited(
    mut response: reqwest::Response,
    limit: usize,
) -> ProviderResult<Vec<u8>> {
    ensure_success(response.status())?;
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(ProviderError::PayloadTooLarge);
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(map_request_error)? {
        if body.len().saturating_add(chunk.len()) > limit {
            return Err(ProviderError::PayloadTooLarge);
        }
        body.extend_from_slice(&chunk);
        if let Ok(mut chunk) = chunk.try_into_mut() {
            chunk.zeroize();
        }
    }
    Ok(std::mem::take(&mut *body))
}

pub(crate) async fn read_json_limited(
    response: reqwest::Response,
    limit: usize,
) -> ProviderResult<serde_json::Value> {
    let body = Zeroizing::new(read_limited(response, limit).await?);
    serde_json::from_slice(&body).map_err(|_| ProviderError::InvalidResponse)
}

pub(crate) fn map_request_error(error: reqwest::Error) -> ProviderError {
    if error.is_timeout() {
        ProviderError::TimedOut
    } else {
        ProviderError::Network
    }
}

fn address_is_allowed(address: IpAddr, allow_private: bool) -> bool {
    if allow_private {
        return address.is_loopback();
    }
    match address {
        IpAddr::V4(address) => public_ipv4(address),
        IpAddr::V6(address) => public_ipv6(address),
    }
}

fn public_ipv4(address: Ipv4Addr) -> bool {
    if address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_unspecified()
        || address.is_multicast()
        || address.is_broadcast()
        || address.is_documentation()
    {
        return false;
    }
    let [first, second, _, _] = address.octets();
    !((first == 100 && (64..=127).contains(&second))
        || (first == 192 && second == 0 && address.octets()[2] == 0)
        || (first == 198 && (second == 18 || second == 19))
        || (first == 192 && second == 88 && address.octets()[2] == 99))
}

fn public_ipv6(address: Ipv6Addr) -> bool {
    if let Some(mapped) = address.to_ipv4_mapped() {
        return public_ipv4(mapped);
    }
    if address.is_loopback()
        || address.is_unspecified()
        || address.is_multicast()
        || address.is_unique_local()
        || address.is_unicast_link_local()
    {
        return false;
    }
    let segments = address.segments();
    !((segments[0] & 0xfe00) == 0xfc00
        || (segments[0] & 0xffc0) == 0xfe80
        || (segments[0] == 0x2001 && segments[1] == 0x0db8)
        || (segments[0] == 0x0100 && segments[1..7] == [0; 6]))
}

#[cfg(test)]
mod tests {
    use super::{address_is_allowed, append_path, endpoint, public_ipv4, public_ipv6};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    #[test]
    fn rejects_private_and_special_addresses() {
        for value in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "192.0.2.1",
            "224.0.0.1",
        ] {
            assert!(!address_is_allowed(value.parse().unwrap(), false));
        }
        assert!(address_is_allowed("8.8.8.8".parse().unwrap(), false));
        assert!(address_is_allowed("127.0.0.1".parse().unwrap(), true));
        assert!(!address_is_allowed("192.168.1.2".parse().unwrap(), true));
    }

    #[test]
    fn handles_ipv6_mapped_and_unique_local_addresses() {
        let mapped: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        assert!(!address_is_allowed(mapped, false));
        assert!(!public_ipv6("fd00::1".parse::<Ipv6Addr>().unwrap()));
        assert!(public_ipv6(
            "2606:4700:4700::1111".parse::<Ipv6Addr>().unwrap()
        ));
        assert!(public_ipv4(Ipv4Addr::new(1, 1, 1, 1)));
    }

    #[test]
    fn preserves_local_base_paths_and_rejects_queries() {
        let url =
            append_path("http://localhost:11434/v1/", true, &["chat", "completions"]).unwrap();
        assert_eq!(url.as_str(), "http://localhost:11434/v1/chat/completions");
        assert!(endpoint("https://example.com/v1?key=secret", false).is_err());
    }
}
