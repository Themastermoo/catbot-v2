//! A sign-in finished in a browser on another device: its last address leads to this computer,
//! where that browser can't go. The person pastes it, and Catbot passes it on.

use std::time::Duration;

/// Only to the address on this computer that the sign-in page itself named.
pub async fn deliver_callback(page: &str, pasted: &str) -> Result<(), String> {
    let page = reqwest::Url::parse(page).map_err(|_| "The sign-in page's address can't be read.")?;
    let back = page.query_pairs().find(|(k, _)| k == "redirect_uri").map(|(_, v)| v.into_owned()).ok_or("This sign-in doesn't come back to an address.")?;
    let back = reqwest::Url::parse(&back).map_err(|_| "The sign-in page's address can't be read.")?;
    let pasted = reqwest::Url::parse(pasted.trim()).map_err(|_| "Paste the whole address from the browser's address bar.")?;
    let local = matches!(back.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) && back.scheme() == "http";
    let same = pasted.scheme() == back.scheme() && pasted.host_str() == back.host_str() && pasted.port_or_known_default() == back.port_or_known_default() && pasted.path() == back.path();
    if !local || !same {
        return Err("That isn't the address this sign-in comes back to.".into());
    }
    let http = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().map_err(|e| e.to_string())?;
    let answer = http.get(pasted).timeout(Duration::from_secs(30)).send().await.map_err(|_| "The sign-in had already finished or stopped. Start it again.")?;
    if answer.status().is_success() || answer.status().is_redirection() { Ok(()) } else { Err(format!("The sign-in didn't take it ({}).", answer.status())) }
}
