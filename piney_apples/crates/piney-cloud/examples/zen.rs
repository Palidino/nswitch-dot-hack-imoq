//! Checks HTTPS to GitHub and that the OAuth app gives device-flow codes
//! (no account is touched: the code is never typed in).
fn main() {
    println!("zen: {:?}", piney_cloud::probe());
    match piney_cloud::github::device_code(piney_cloud::github::CLIENT_ID) {
        Ok(c) => println!("device flow: a code came back ({} chars), {} every {} s for {} s", c.user_code.len(), c.verification_uri, c.interval, c.expires_in),
        Err(e) => println!("device flow: {e}"),
    }
}
