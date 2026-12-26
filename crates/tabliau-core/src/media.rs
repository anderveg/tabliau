use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use chrono::Utc;
use reqwest::{redirect::Policy, Client};
use url::Url;

use crate::error::{Result, TabliauError};
use crate::model::{BlockKind, VideoSource};
use crate::vault::Vault;

const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_MEDIA_BYTES: usize = 5 * 1024 * 1024;

/// Résultat d'analyse d'une URL vidéo reconnue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedVideoUrl {
    pub provider: String,
    pub video_id: String,
    pub canonical_url: String,
    pub embed_url: String,
    pub default_thumbnail_url: Option<String>,
}

/// Métadonnées extraites d'une page HTML (OpenGraph / Twitter / `<title>`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedMeta {
    pub title: Option<String>,
    pub description: Option<String>,
    pub site_name: Option<String>,
    pub image_url: Option<String>,
    pub favicon_url: Option<String>,
}

/// Détecte si une URL correspond à une vidéo supportée (YouTube, Vimeo, PeerTube, Dailymotion, directe).
pub fn parse_video_url(raw_url: &str) -> Option<ParsedVideoUrl> {
    let url = Url::parse(raw_url.trim()).ok()?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return None;
    }

    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();

    // YouTube
    if host == "youtu.be" {
        if let Some(id) = segments.first() {
            if is_valid_id(id) {
                return Some(youtube_parsed(id));
            }
        }
    }
    if host == "youtube.com" || host.ends_with(".youtube.com") || host == "youtube-nocookie.com" || host.ends_with(".youtube-nocookie.com") {
        if url.path() == "/watch" {
            if let Some((_, v)) = url.query_pairs().find(|(k, _)| k == "v") {
                if is_valid_id(&v) {
                    return Some(youtube_parsed(&v));
                }
            }
        }
        if segments.len() >= 2 && matches!(segments[0], "shorts" | "embed" | "live") {
            let id = segments[1];
            if is_valid_id(id) {
                return Some(youtube_parsed(id));
            }
        }
    }

    // Vimeo
    if host == "vimeo.com" || host == "www.vimeo.com" {
        if let Some(id) = segments.last() {
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                return Some(vimeo_parsed(id));
            }
        }
    }
    if host == "player.vimeo.com" && segments.len() >= 2 && segments[0] == "video" {
        let id = segments[1];
        if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
            return Some(vimeo_parsed(id));
        }
    }

    // Dailymotion
    if host == "dai.ly" {
        if let Some(id) = segments.first() {
            if is_valid_id(id) {
                return Some(dailymotion_parsed(id));
            }
        }
    }
    if (host == "dailymotion.com" || host.ends_with(".dailymotion.com"))
        && segments.len() >= 2
        && segments[0] == "video"
    {
        let id = segments[1];
        if is_valid_id(id) {
            return Some(dailymotion_parsed(id));
        }
    }

    // PeerTube (/w/<id>, /videos/watch/<id>, /videos/embed/<id>) — uniquement https sur nom de domaine
    if url.scheme() == "https" && host.parse::<IpAddr>().is_err() {
        if let Some(id) = match segments.as_slice() {
            ["w", id] => Some(*id),
            ["videos", "watch", id] => Some(*id),
            ["videos", "embed", id] => Some(*id),
            _ => None,
        } {
            if is_valid_id(id) {
                let origin = format!("https://{}", host_with_port(&url));
                return Some(ParsedVideoUrl {
                    provider: "peertube".to_string(),
                    video_id: id.to_string(),
                    canonical_url: format!("{origin}/w/{id}"),
                    embed_url: format!("{origin}/videos/embed/{id}?autoplay=1"),
                    default_thumbnail_url: None,
                });
            }
        }
    }

    // Fichier vidéo direct (.mp4, .webm, .ogv)
    let lower_path = url.path().to_ascii_lowercase();
    if lower_path.ends_with(".mp4") || lower_path.ends_with(".webm") || lower_path.ends_with(".ogv")
    {
        return Some(ParsedVideoUrl {
            provider: "direct".to_string(),
            video_id: lower_path,
            canonical_url: url.to_string(),
            embed_url: url.to_string(),
            default_thumbnail_url: None,
        });
    }

    None
}

fn host_with_port(url: &Url) -> String {
    match (url.host_str(), url.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => String::new(),
    }
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn youtube_parsed(id: &str) -> ParsedVideoUrl {
    ParsedVideoUrl {
        provider: "youtube".to_string(),
        video_id: id.to_string(),
        canonical_url: format!("https://www.youtube.com/watch?v={id}"),
        embed_url: format!("https://www.youtube-nocookie.com/embed/{id}?autoplay=1&rel=0"),
        default_thumbnail_url: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
    }
}

fn vimeo_parsed(id: &str) -> ParsedVideoUrl {
    ParsedVideoUrl {
        provider: "vimeo".to_string(),
        video_id: id.to_string(),
        canonical_url: format!("https://vimeo.com/{id}"),
        embed_url: format!("https://player.vimeo.com/video/{id}?autoplay=1&dnt=1"),
        default_thumbnail_url: None,
    }
}

fn dailymotion_parsed(id: &str) -> ParsedVideoUrl {
    ParsedVideoUrl {
        provider: "dailymotion".to_string(),
        video_id: id.to_string(),
        canonical_url: format!("https://www.dailymotion.com/video/{id}"),
        embed_url: format!("https://geo.dailymotion.com/player.html?video={id}"),
        default_thumbnail_url: None,
    }
}

/// Extrait les métadonnées OpenGraph, Twitter et `<title>` d'un document HTML.
pub fn extract_html_metadata(html: &str, base_url: &Url) -> ExtractedMeta {
    let mut meta = ExtractedMeta::default();
    let lower = html.to_ascii_lowercase();

    // <title>...</title>
    if let Some(start_tag) = lower.find("<title") {
        if let Some(gt_rel) = lower[start_tag..].find('>') {
            let content_start = start_tag + gt_rel + 1;
            if let Some(end_rel) = lower[content_start..].find("</title>") {
                let raw_title = &html[content_start..content_start + end_rel];
                let decoded = decode_html_entities(raw_title).trim().to_string();
                if !decoded.is_empty() {
                    meta.title = Some(truncate_chars(&decoded, 300));
                }
            }
        }
    }

    // Parcours des balises <meta ...>
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<meta") {
        let tag_start = pos + rel;
        let Some(end_rel) = lower[tag_start..].find('>') else {
            break;
        };
        let tag = &html[tag_start..tag_start + end_rel + 1];
        pos = tag_start + end_rel + 1;

        let prop = get_html_attr(tag, "property").or_else(|| get_html_attr(tag, "name"));
        let content = get_html_attr(tag, "content");
        let (Some(key), Some(val)) = (prop, content) else {
            continue;
        };

        let val_clean = decode_html_entities(&val).trim().to_string();
        if val_clean.is_empty() {
            continue;
        }

        match key.to_ascii_lowercase().as_str() {
            "og:title" => meta.title = Some(truncate_chars(&val_clean, 300)),
            "twitter:title" if meta.title.is_none() => {
                meta.title = Some(truncate_chars(&val_clean, 300))
            }
            "og:description" => meta.description = Some(truncate_chars(&val_clean, 600)),
            "description" | "twitter:description" if meta.description.is_none() => {
                meta.description = Some(truncate_chars(&val_clean, 600));
            }
            "og:site_name" => meta.site_name = Some(truncate_chars(&val_clean, 120)),
            "og:image" | "og:image:url" => {
                if let Ok(resolved) = base_url.join(&val_clean) {
                    if matches!(resolved.scheme(), "http" | "https") {
                        meta.image_url = Some(resolved.to_string());
                    }
                }
            }
            "twitter:image" if meta.image_url.is_none() => {
                if let Ok(resolved) = base_url.join(&val_clean) {
                    if matches!(resolved.scheme(), "http" | "https") {
                        meta.image_url = Some(resolved.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    // Parcours des balises <link ... rel="icon" ...>
    let mut lpos = 0;
    while let Some(rel) = lower[lpos..].find("<link") {
        let tag_start = lpos + rel;
        let Some(end_rel) = lower[tag_start..].find('>') else {
            break;
        };
        let tag = &html[tag_start..tag_start + end_rel + 1];
        lpos = tag_start + end_rel + 1;

        let Some(rel_attr) = get_html_attr(tag, "rel") else {
            continue;
        };
        let rel_lower = rel_attr.to_ascii_lowercase();
        if rel_lower.split_whitespace().any(|t| t == "icon") {
            if let Some(href) = get_html_attr(tag, "href") {
                let href_clean = decode_html_entities(&href).trim().to_string();
                if let Ok(resolved) = base_url.join(&href_clean) {
                    if matches!(resolved.scheme(), "http" | "https") {
                        meta.favicon_url = Some(resolved.to_string());
                        break;
                    }
                }
            }
        }
    }

    meta
}

fn get_html_attr(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{attr_name}=");
    let mut search_from = 0;

    while let Some(rel) = lower[search_from..].find(&needle) {
        let idx = search_from + rel;
        if idx > 0 {
            let prev = lower.as_bytes()[idx - 1];
            if !prev.is_ascii_whitespace() && prev != b'<' {
                search_from = idx + needle.len();
                continue;
            }
        }
        let after = tag[idx + needle.len()..].trim_start();
        let mut chars = after.chars();
        let quote = chars.next()?;
        if quote == '"' || quote == '\'' {
            let rest = &after[1..];
            let end = rest.find(quote)?;
            return Some(rest[..end].to_string());
        } else {
            let end = after
                .find(|c: char| c.is_ascii_whitespace() || c == '>')
                .unwrap_or(after.len());
            return Some(after[..end].to_string());
        }
    }
    None
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn decode_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(semi) = after.find(';').filter(|&idx| idx <= 12) {
            let entity = &after[1..semi];
            let decoded_char = if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(dec) = entity.strip_prefix('#') {
                dec.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                match entity {
                    "amp" => Some('&'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "nbsp" => Some(' '),
                    "rsquo" => Some('’'),
                    "lsquo" => Some('‘'),
                    "rdquo" => Some('”'),
                    "ldquo" => Some('“'),
                    "mdash" => Some('—'),
                    "ndash" => Some('–'),
                    "hellip" => Some('…'),
                    "laquo" => Some('«'),
                    "raquo" => Some('»'),
                    "eacute" => Some('é'),
                    "egrave" => Some('è'),
                    "ecirc" => Some('ê'),
                    "agrave" => Some('à'),
                    "ccedil" => Some('ç'),
                    _ => None,
                }
            };
            if let Some(ch) = decoded_char {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

/// Résout en asynchrone un hôte public et vérifie que toutes ses IP sont routables publiquement.
async fn resolve_public_socket_addr(url: &Url) -> Option<(String, SocketAddr)> {
    if !is_safe_public_url(url) {
        return None;
    }
    let host = url.host_str()?;
    let port = url.port_or_known_default()?;
    let clean_host = host.trim_start_matches('[').trim_end_matches(']').to_string();
    let addrs = tokio::net::lookup_host((clean_host.as_str(), port))
        .await
        .ok()?;
    let mut first: Option<SocketAddr> = None;
    for addr in addrs {
        if !is_safe_public_ip(addr.ip()) {
            return None;
        }
        if first.is_none() {
            first = Some(addr);
        }
    }
    first.map(|addr| (clean_host, addr))
}

/// Vérifie qu'une adresse IP est publiquement routable (non locale, non privée, y compris IPv4-mappée et CGNAT).
pub fn is_safe_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            let is_this_net = octets[0] == 0;
            let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
            let is_benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
            let is_doc = (octets[0] == 192 && octets[1] == 0 && octets[2] == 2)
                || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
                || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113);
            let is_reserved_240 = octets[0] >= 240;

            !v4.is_loopback()
                && !v4.is_private()
                && !v4.is_link_local()
                && !v4.is_unspecified()
                && !v4.is_broadcast()
                && !v4.is_multicast()
                && !is_this_net
                && !is_cgnat
                && !is_benchmark
                && !is_doc
                && !is_reserved_240
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped().or_else(|| v6.to_ipv4()) {
                return is_safe_public_ip(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            let is_ula = (seg[0] & 0xfe00) == 0xfc00;
            let is_link_local = (seg[0] & 0xffc0) == 0xfe80;
            let is_site_local = (seg[0] & 0xffc0) == 0xfec0;
            let is_nat64 = seg[0] == 0x0064 && seg[1] == 0xff9b;
            let is_doc = seg[0] == 0x2001 && seg[1] == 0x0db8;
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && !is_ula
                && !is_link_local
                && !is_site_local
                && !is_nat64
                && !is_doc
        }
    }
}

/// Vérifie qu'une URL pointe vers un hôte public `http`/`https` (protection anti-SSRF).
pub fn is_safe_public_url(url: &Url) -> bool {
    if url.scheme() != "http" && url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
    {
        return false;
    }
    let clean_ip = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = clean_ip.parse::<IpAddr>() {
        return is_safe_public_ip(ip);
    }
    true
}

fn ext_from_content_type_or_url(ct: Option<&str>, url_str: &str) -> Option<&'static str> {
    let probe = ct.unwrap_or("").to_ascii_lowercase();
    let mime_main = probe.split(';').next().unwrap_or("").trim();
    if mime_main.contains("svg")
        || mime_main.contains("html")
        || mime_main.contains("xml")
        || mime_main.contains("javascript")
    {
        return None;
    }
    match mime_main {
        "image/png" => return Some("png"),
        "image/jpeg" | "image/jpg" => return Some("jpg"),
        "image/webp" => return Some("webp"),
        "image/gif" => return Some("gif"),
        "image/avif" => return Some("avif"),
        "image/x-icon" | "image/vnd.microsoft.icon" => return Some("ico"),
        "" => {}
        other if !other.starts_with("image/") => return None,
        _ => {}
    }
    let path_lower = Url::parse(url_str)
        .ok()
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_else(|| url_str.to_ascii_lowercase());
    if path_lower.ends_with(".svg") {
        return None;
    }
    for (suffix, ext) in [
        (".png", "png"),
        (".webp", "webp"),
        (".gif", "gif"),
        (".avif", "avif"),
        (".ico", "ico"),
        (".jpeg", "jpg"),
        (".jpg", "jpg"),
    ] {
        if path_lower.ends_with(suffix) {
            return Some(ext);
        }
    }
    if mime_main.starts_with("image/") {
        Some("jpg")
    } else {
        None
    }
}

/// Vérifie les *magic bytes* d'une image raster sûre (PNG, JPEG, GIF, WebP, ICO, AVIF).
pub fn detect_image_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("jpg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        return Some("ico");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis") {
        return Some("avif");
    }
    None
}

async fn download_limited_bytes(
    url: &str,
    max_bytes: usize,
    clients: &mut HashMap<(String, SocketAddr), Client>,
) -> Option<(Vec<u8>, Option<String>)> {
    let mut current = Url::parse(url).ok()?;
    for _ in 0..=5 {
        let (clean_host, pinned_addr) = resolve_public_socket_addr(&current).await?;
        let key = (clean_host.clone(), pinned_addr);
        if !clients.contains_key(&key) {
            let ua = format!("Tabliau/{} (+https://github.com)", crate::VERSION);
            let built = Client::builder()
                .timeout(Duration::from_secs(8))
                .redirect(Policy::none())
                .user_agent(ua)
                .resolve(&clean_host, pinned_addr)
                .build()
                .ok()?;
            clients.insert(key.clone(), built);
        }
        let client = clients.get(&key)?;

        let mut resp = client.get(current.clone()).send().await.ok()?;
        if resp.status().is_redirection() {
            let loc = resp.headers().get(reqwest::header::LOCATION)?.to_str().ok()?;
            let next = current.join(loc).ok()?;
            if current.scheme() == "https" && next.scheme() != "https" {
                return None;
            }
            current = next;
            continue;
        }
        if !resp.status().is_success() {
            return None;
        }
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        if resp.content_length().is_some_and(|l| l as usize > max_bytes) {
            return None;
        }

        let mut buf = Vec::with_capacity(
            resp.content_length().unwrap_or(0).min(max_bytes as u64) as usize,
        );
        while let Some(chunk) = resp.chunk().await.ok()? {
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return None;
            }
            buf.extend_from_slice(&chunk);
        }
        return Some((buf, ct));
    }
    None
}

async fn cache_remote_asset(
    vault: &Vault,
    rel_path: &str,
    url: &str,
    max_bytes: usize,
    prefix: &str,
    clients: &mut HashMap<(String, SocketAddr), Client>,
) -> Option<String> {
    let (bytes, ct) = download_limited_bytes(url, max_bytes, clients).await?;
    let _mime_ok = ext_from_content_type_or_url(ct.as_deref(), url)?;
    let ext = detect_image_magic(&bytes)?;
    vault.store_page_asset(rel_path, &bytes, ext, Some(prefix)).ok()
}

async fn fetch_html_metadata(
    url: &Url,
    clients: &mut HashMap<(String, SocketAddr), Client>,
) -> Option<ExtractedMeta> {
    let (bytes, ct) = download_limited_bytes(url.as_str(), MAX_HTML_BYTES, clients).await?;
    if let Some(ct_str) = ct {
        let lower = ct_str.to_ascii_lowercase();
        if !lower.contains("html") && !lower.contains("xhtml") && !lower.contains("text/plain") {
            return None;
        }
    }
    Some(extract_html_metadata(&String::from_utf8_lossy(&bytes), url))
}

/// Enrichit une URL (`bookmark` ou `video`) en récupérant OpenGraph et en mettant en cache
/// la miniature/favicon dans `<page>/assets/`. Dégrade proprement si la connexion est absente.
pub async fn enrich_url(vault: &Vault, rel_path: &str, raw_url: &str) -> Result<BlockKind> {
    let parsed_url = Url::parse(raw_url.trim())
        .map_err(|_| TabliauError::InvalidFormat(format!("URL invalide : {raw_url}")))?;
    if !is_safe_public_url(&parsed_url) {
        return Err(TabliauError::InvalidFormat(
            "seules les URL publiques http:// et https:// sont autorisées".to_string(),
        ));
    }

    let mut clients: HashMap<(String, SocketAddr), Client> = HashMap::new();

    if let Some(video) = parse_video_url(parsed_url.as_str()) {
        let mut title = None;
        let mut remote_thumb = video.default_thumbnail_url.clone();

        if video.provider != "direct" {
            if let Some(meta) = fetch_html_metadata(&parsed_url, &mut clients).await {
                title = meta.title;
                remote_thumb = remote_thumb.or(meta.image_url);
            }
        }

        let thumbnail = match remote_thumb {
            Some(thumb_url) => {
                cache_remote_asset(
                    vault,
                    rel_path,
                    &thumb_url,
                    MAX_MEDIA_BYTES,
                    "thumb",
                    &mut clients,
                )
                .await
            }
            None => None,
        };

        return Ok(BlockKind::Video {
            source: VideoSource::Remote,
            provider: Some(video.provider),
            video_id: Some(video.video_id),
            url: Some(video.canonical_url),
            embed_url: Some(video.embed_url),
            title,
            thumbnail,
            asset: None,
        });
    }

    let mut title = None;
    let mut description = None;
    let mut site_name = parsed_url.host_str().map(str::to_string);
    let mut thumbnail = None;
    let mut favicon = None;
    let mut fetched_at = None;

    if let Some(meta) = fetch_html_metadata(&parsed_url, &mut clients).await {
        fetched_at = Some(Utc::now());
        title = meta.title;
        description = meta.description;
        if meta.site_name.is_some() {
            site_name = meta.site_name;
        }
        if let Some(img_url) = meta.image_url {
            thumbnail = cache_remote_asset(
                vault,
                rel_path,
                &img_url,
                MAX_MEDIA_BYTES,
                "thumb",
                &mut clients,
            )
            .await;
        }
        let fav_url = meta.favicon_url.or_else(|| {
            parsed_url
                .origin()
                .ascii_serialization()
                .parse::<Url>()
                .ok()
                .and_then(|o| o.join("/favicon.ico").ok())
                .map(|u| u.to_string())
        });
        if let Some(fav) = fav_url {
            favicon = cache_remote_asset(
                vault,
                rel_path,
                &fav,
                512 * 1024,
                "fav",
                &mut clients,
            )
            .await;
        }
    }

    Ok(BlockKind::Bookmark {
        url: parsed_url.to_string(),
        title,
        description,
        site_name,
        favicon,
        thumbnail,
        fetched_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_supported_video_providers() {
        let yt = parse_video_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
        assert_eq!(yt.provider, "youtube");
        assert_eq!(yt.video_id, "dQw4w9WgXcQ");
        assert_eq!(
            yt.embed_url,
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?autoplay=1&rel=0"
        );
        assert!(yt.default_thumbnail_url.is_some());

        let yt_short = parse_video_url("https://youtu.be/dQw4w9WgXcQ").unwrap();
        assert_eq!(yt_short.provider, "youtube");
        assert_eq!(yt_short.video_id, "dQw4w9WgXcQ");

        let vimeo = parse_video_url("https://vimeo.com/12345678").unwrap();
        assert_eq!(vimeo.provider, "vimeo");
        assert_eq!(
            vimeo.embed_url,
            "https://player.vimeo.com/video/12345678?autoplay=1&dnt=1"
        );

        let pt = parse_video_url("https://framatube.org/w/abcDEF123").unwrap();
        assert_eq!(pt.provider, "peertube");
        assert_eq!(
            pt.embed_url,
            "https://framatube.org/videos/embed/abcDEF123?autoplay=1"
        );

        let dm = parse_video_url("https://dai.ly/x8abcde").unwrap();
        assert_eq!(dm.provider, "dailymotion");

        let mp4 = parse_video_url("https://example.org/media/demo.mp4").unwrap();
        assert_eq!(mp4.provider, "direct");

        assert!(parse_video_url("https://github.com/AlienTechSoftware/notecraft").is_none());
        assert!(parse_video_url("https://evil-youtube.com/watch?v=dQw4w9WgXcQ").is_none());
        assert!(parse_video_url("https://notdailymotion.com/video/x8abcde").is_none());
        assert!(parse_video_url("http://framatube.org/w/abcDEF123").is_none());
    }

    #[test]
    fn extracts_opengraph_and_relative_urls() {
        let html = r#"
        <!doctype html>
        <html>
          <head>
            <title>Fallback Title</title>
            <meta property="og:title" content="Tabliau &amp; Co" />
            <meta name="description" content="Prise de notes &quot;local-first&quot;" />
            <meta property="og:site_name" content="Tabliau" />
            <meta property='og:image' content='/img/cover.png' />
            <link rel="shortcut icon" href="/favicon.svg" />
          </head>
        </html>
        "#;
        let base = Url::parse("https://tabliau.example.org/docs/intro").unwrap();
        let meta = extract_html_metadata(html, &base);
        assert_eq!(meta.title.as_deref(), Some("Tabliau & Co"));
        assert_eq!(
            meta.description.as_deref(),
            Some("Prise de notes \"local-first\"")
        );
        assert_eq!(meta.site_name.as_deref(), Some("Tabliau"));
        assert_eq!(
            meta.image_url.as_deref(),
            Some("https://tabliau.example.org/img/cover.png")
        );
        assert_eq!(
            meta.favicon_url.as_deref(),
            Some("https://tabliau.example.org/favicon.svg")
        );
    }

    #[test]
    fn ssrf_guard_blocks_private_and_local_urls() {
        assert!(is_safe_public_url(&Url::parse("https://github.com").unwrap()));
        assert!(!is_safe_public_url(&Url::parse("http://127.0.0.1:8080").unwrap()));
        assert!(!is_safe_public_url(&Url::parse("http://169.254.169.254/latest").unwrap()));
        assert!(!is_safe_public_url(&Url::parse("http://10.0.0.1").unwrap()));
        assert!(!is_safe_public_url(&Url::parse("http://192.168.1.1").unwrap()));
        assert!(!is_safe_public_url(&Url::parse("http://localhost:3030").unwrap()));
        assert!(!is_safe_public_url(&Url::parse("http://[::1]/").unwrap()));
    }

    #[test]
    fn ssrf_ip_and_dns_guards_reject_non_public_targets() {
        assert!(is_safe_public_ip("93.184.216.34".parse().unwrap()));
        assert!(is_safe_public_ip("2606:4700:4700::1111".parse().unwrap()));
        assert!(!is_safe_public_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_safe_public_ip("10.1.2.3".parse().unwrap()));
        assert!(!is_safe_public_ip("169.254.169.254".parse().unwrap()));
        assert!(!is_safe_public_ip("::1".parse().unwrap()));
        assert!(!is_safe_public_ip("fc00::1".parse().unwrap()));
        assert!(!is_safe_public_ip("fe80::1".parse().unwrap()));
        assert!(!is_safe_public_ip("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_safe_public_ip("100.64.0.1".parse().unwrap()));
    }

    #[test]
    fn html_entities_image_mime_and_magic_bytes() {
        assert_eq!(
            decode_html_entities("L&#x27;article &eacute;tudi&eacute; &mdash; A &amp; B"),
            "L'article étudié — A & B"
        );
        assert_eq!(
            ext_from_content_type_or_url(Some("image/svg+xml"), "https://example.org/a.svg"),
            None
        );
        assert_eq!(
            ext_from_content_type_or_url(Some("text/html; charset=utf-8"), "https://example.org/a.png"),
            None
        );
        assert_eq!(
            ext_from_content_type_or_url(Some("image/png"), "https://example.org/a"),
            Some("png")
        );
        assert_eq!(
            detect_image_magic(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]),
            Some("png")
        );
        assert_eq!(detect_image_magic(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(detect_image_magic(b"GIF89a..."), Some("gif"));
        assert_eq!(detect_image_magic(b"RIFF1234WEBP"), Some("webp"));
        assert_eq!(detect_image_magic(b"<svg></svg>"), None);
        assert_eq!(detect_image_magic(b"<html>bad</html>"), None);
    }
}
