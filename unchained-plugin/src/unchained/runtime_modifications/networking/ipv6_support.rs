//! IPv6 support for browser endpoints and native UDP pings.

use unchained_sdk::Chivalry2::Engine::Runtime::Online::ICMP::Icmp::{FUDPPing, FIcmpEchoResultCallback};
use unchained_sdk::Chivalry2::Engine::{FString, TArray, TCHAR};
use unchained_sdk::Chivalry2::Plugins::OnlineSubsystemPlayFab::OnlineSessionInterfacePlayFab::*;
use unchained_sdk::Chivalry2::Plugins::OnlineSubsystemPlayFab::OpenAPIMerged::OpenAPIClientApi::GetCurrentGamesPostResponse;
use crate::unchained::tools::hook_globals::cli_args;
use std::cell::Cell;

#[unchained_macros_core::bind_func_detour(FUDPPing::UDPEcho, || !cli_args().is_server())]
unsafe fn ipv6_udp_echo(
    #[mutability_override] endpoint: *mut FString,
    timeout: f32,
    callback: *mut FIcmpEchoResultCallback,
) {
    if !endpoint.is_null() {
        let text = unsafe { (*endpoint).to_string() };
        strace!("UDPEcho: received endpoint {text}");
        if let Some(normalized) = bracket_ipv6_udp_endpoint(&text) {
            strace!("UDPEcho: normalizing IPv6 endpoint to {normalized}");
            let mut normalized = FString::from(normalized.as_str());
            return unsafe { FUDPPing::UDPEcho(&mut normalized, timeout, callback) };
        }
    }
    unsafe { FUDPPing::UDPEcho(endpoint, timeout, callback) };
}

#[unchained_macros_core::bind_func_detour(FString::Find, || !cli_args().is_server())]
pub(crate) unsafe fn find_detour(
    this: *const FString,
    needle: *const TCHAR,
    search_case: i32,
    search_direction: i32,
    start_position: i32,
) -> i32 {
    let scope = EndpointSearch::current();
    if (scope.browser || scope.ping) && !this.is_null() && unsafe { is_colon(needle) } {
        let endpoint = unsafe { (*this).as_slice() };
        if let Some(index) = ipv6_separator(endpoint) {
            if scope.browser {
                return -1;
            }
            return index as i32;
        }
    }
    unsafe { this.Find(needle, search_case, search_direction, start_position) }
}

#[unchained_macros_core::bind_func_detour(FString::ParseIntoArray, || !cli_args().is_server())]
pub(crate) unsafe fn parse_into_array_detour(
    this: *const FString,
    output: *mut TArray<FString>,
    delimiter: *const TCHAR,
    cull_empty: bool,
) -> i32 {
    // UDPEchoImpl splits on a worker thread, outside the browser's TLS scopes.
    if !this.is_null()
        && !output.is_null()
        && unsafe { is_colon(delimiter) && (*this).as_slice().starts_with(&[b'[' as u16]) }
    {
        let endpoint = unsafe { (*this).to_string() };
        if let Some((host, port)) = split_ipv6_udp_endpoint(&endpoint) {
            let mut parts = TArray::<FString>::new();
            parts.push(FString::from(host));
            parts.push(FString::from(port));
            unsafe {
                *output = parts;
            }
            strace!("ParseIntoArray: IPv6 endpoint split into host and port");
            return 2;
        }
    }
    unsafe { this.ParseIntoArray(output, delimiter, cull_empty) }
}

#[unchained_macros_core::bind_func_detour(FOnlineSessionPlayFab::OnGetCurrentGames, || !cli_args().is_server())]
pub(crate) unsafe fn on_get_current_games_detour(
    this: *mut FOnlineSessionPlayFab,
    response: *mut GetCurrentGamesPostResponse,
    extra: i32,
) {
    EndpointSearch::within(|scope| scope.browser = true, || unsafe {
        this.OnGetCurrentGames(response, extra);
    });
}

#[unchained_macros_core::bind_func_detour(FOnlineSessionPlayFab::PingSomeServers, || !cli_args().is_server())]
pub(crate) unsafe fn ping_some_servers_detour(this: *mut FOnlineSessionPlayFab, max_servers: i32) {
    EndpointSearch::within(|scope| scope.ping = true, || {
        strace!("PingSomeServers called");
        unsafe { this.PingSomeServers(max_servers) };
    });
}

#[derive(Clone, Copy)]
struct EndpointSearch {
    browser: bool,
    ping: bool,
}

impl EndpointSearch {
    fn with_state<T>(f: impl FnOnce(&Cell<Self>) -> T) -> T {
        thread_local! {
            static SCOPE: Cell<EndpointSearch> = const { Cell::new(EndpointSearch { browser: false, ping: false }) };
        }
        SCOPE.with(f)
    }

    fn current() -> Self {
        Self::with_state(Cell::get)
    }

    fn within(enter: impl FnOnce(&mut Self), f: impl FnOnce()) {
        struct Restore<'a>(&'a Cell<EndpointSearch>, EndpointSearch);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }
        Self::with_state(|scope| {
            let mut next = scope.get();
            enter(&mut next);
            let _restore = Restore(scope, scope.replace(next));
            f();
        });
    }
}

fn split_ipv6_udp_endpoint(endpoint: &str) -> Option<(&str, &str)> {
    let (host, port) = endpoint.strip_prefix('[')?.split_once("]:")?;
    // Validate the address but pass the native interface name or index through.
    let address = match host.split_once('%') {
        Some((_, "")) => return None,
        Some((address, _scope)) => address,
        None => host,
    };
    address.parse::<std::net::Ipv6Addr>().ok()?;
    port.parse::<u16>().ok()?;
    Some((host, port))
}

// Native arguments are NUL-terminated. Inspect the second unit only after ':'.
unsafe fn is_colon(text: *const TCHAR) -> bool {
    !text.is_null() && unsafe { *text == b':' as u16 && *text.add(1) == 0 }
}

fn ipv6_separator(endpoint: &[TCHAR]) -> Option<usize> {
    let index = endpoint.iter().rposition(|&unit| unit == b':' as u16)?;
    endpoint[..index].contains(&(b':' as u16)).then_some(index)
}

fn bracket_ipv6_udp_endpoint(endpoint: &str) -> Option<String> {
    if endpoint.starts_with('[') || endpoint.matches(':').count() < 2 {
        return None;
    }
    let separator = endpoint.rfind(':')?;
    let host = &endpoint[..separator];
    let port = &endpoint[separator + 1..];
    if host.is_empty() || port.is_empty() || port.parse::<u16>().is_err() {
        return None;
    }
    Some(format!("[{host}]:{port}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_endpoint_search_restores_outer_scope() {
        EndpointSearch::within(|scope| scope.browser = true, || {
            EndpointSearch::within(|scope| scope.ping = true, || {
                let scope = EndpointSearch::current();
                assert!(scope.browser && scope.ping);
            });
            let scope = EndpointSearch::current();
            assert!(scope.browser && !scope.ping);
        });
        let scope = EndpointSearch::current();
        assert!(!scope.browser && !scope.ping);
    }

    #[test_case::test_case("[::1]:80", Some(("::1", "80")); "loopback")]
    #[test_case::test_case("[fe80::1%3]:7777", Some(("fe80::1%3", "7777")); "scope index")]
    #[test_case::test_case("[fe80::1%🦀]:7777", Some(("fe80::1%🦀", "7777")); "scope name")]
    #[test_case::test_case("[label]:80", None; "bracketed text")]
    #[test_case::test_case("[127.0.0.1]:80", None; "bracketed ipv4")]
    #[test_case::test_case("[::1]:65536", None; "invalid port")]
    fn worker_split_requires_ipv6(endpoint: &str, expected: Option<(&str, &str)>) {
        assert_eq!(split_ipv6_udp_endpoint(endpoint), expected);
    }

    #[test]
    fn separator_is_a_native_utf16_index_and_requires_multiple_colons() {
        assert_eq!(
            ipv6_separator(&"[fe80::1%🦀]:80".encode_utf16().collect::<Vec<_>>()),
            Some(12)
        );
        assert_eq!(ipv6_separator(&"localhost:80".encode_utf16().collect::<Vec<_>>()), None);
    }

    #[test_case::test_case("2001:db8::1:7777", Some("[2001:db8::1]:7777"); "ipv6")]
    #[test_case::test_case("::1:7777", Some("[::1]:7777"); "loopback")]
    #[test_case::test_case("fe80::1%3:7777", Some("[fe80::1%3]:7777"); "scope id")]
    #[test_case::test_case("[::1]:7777", None; "already bracketed")]
    #[test_case::test_case("127.0.0.1:7777", None; "ipv4")]
    #[test_case::test_case("localhost:7777", None; "hostname")]
    #[test_case::test_case("::1:", None; "empty port")]
    #[test_case::test_case("::1:invalid", None; "invalid port")]
    #[test_case::test_case("::1:65536", None; "out of range port")]
    fn ipv6_endpoint_normalization_is_preserved(endpoint: &str, expected: Option<&str>) {
        assert_eq!(bracket_ipv6_udp_endpoint(endpoint).as_deref(), expected);
    }
}
