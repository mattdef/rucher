//! Images jointes par collage (presse-papiers) ou glisser-déposer (chemins collés).

use std::io::{Cursor, Read as _};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use image::{ColorType, DynamicImage, GenericImageView as _, ImageFormat, ImageReader};

use super::*;

/// Taille maximale d'une image uploadée (8 Mio, comme le serveur).
const MAX_UPLOAD_BYTES: usize = 8 * 1024 * 1024;
/// Côté maximal après redimensionnement lors d'une ré-encodage.
const MAX_DIMENSION: u32 = 1568;

/// Type MIME d'après les octets magiques (PNG, JPEG, GIF, WebP).
pub(crate) fn image_mime_from_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xFF\xD8\xFF") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn color_has_alpha(color: ColorType) -> bool {
    matches!(
        color,
        ColorType::La8
            | ColorType::La16
            | ColorType::Rgba8
            | ColorType::Rgba16
            | ColorType::Rgba32F
    )
}

fn scaled_dimensions(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (1, 1);
    }
    let longest = width.max(height);
    if longest <= max_side {
        return (width, height);
    }
    let scale = f64::from(max_side) / f64::from(longest);
    let scaled_w = ((f64::from(width) * scale).round() as u32).max(1);
    let scaled_h = ((f64::from(height) * scale).round() as u32).max(1);
    (scaled_w, scaled_h)
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, RucherError> {
    let mut bytes = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .map_err(|err| RucherError::msg(format!("encodage PNG : {err}")))?;
    Ok(bytes)
}

fn encode_jpeg(image: &DynamicImage) -> Result<Vec<u8>, RucherError> {
    let mut bytes = Vec::new();
    {
        let cursor = Cursor::new(&mut bytes);
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(cursor, 85);
        encoder
            .encode_image(image)
            .map_err(|err| RucherError::msg(format!("encodage JPEG : {err}")))?;
    }
    Ok(bytes)
}

/// Ré-encode une image décodée : redimensionnement (côté max 1568), PNG si
/// alpha sinon JPEG, avec réductions successives jusqu'à la limite d'envoi.
fn compress_image(image: DynamicImage) -> Result<(Vec<u8>, String), RucherError> {
    let (width, height) = image.dimensions();
    let (target_w, target_h) = scaled_dimensions(width, height, MAX_DIMENSION);
    let mut current = if (target_w, target_h) == (width, height) {
        image
    } else {
        image.resize_exact(target_w, target_h, image::imageops::FilterType::Triangle)
    };
    for _ in 0..12 {
        if color_has_alpha(current.color()) {
            let png = encode_png(&current)?;
            if png.len() <= MAX_UPLOAD_BYTES {
                return Ok((png, "image/png".to_owned()));
            }
            // PNG encore trop gros : repli JPEG (alpha abandonné).
            let rgb = DynamicImage::ImageRgb8(current.to_rgb8());
            let jpeg = encode_jpeg(&rgb)?;
            if jpeg.len() <= MAX_UPLOAD_BYTES {
                return Ok((jpeg, "image/jpeg".to_owned()));
            }
            current = rgb;
        } else {
            let jpeg = encode_jpeg(&current)?;
            if jpeg.len() <= MAX_UPLOAD_BYTES {
                return Ok((jpeg, "image/jpeg".to_owned()));
            }
        }
        let (current_w, current_h) = current.dimensions();
        if current_w <= 1 && current_h <= 1 {
            break;
        }
        let next_w = ((f64::from(current_w) * 0.75) as u32).max(1);
        let next_h = ((f64::from(current_h) * 0.75) as u32).max(1);
        if (next_w, next_h) == (current_w, current_h) {
            break;
        }
        current = current.resize_exact(next_w, next_h, image::imageops::FilterType::Triangle);
    }
    Err(RucherError::msg(format!(
        "image trop volumineuse après compression (maximum {MAX_UPLOAD_BYTES} octets)"
    )))
}

/// Prépare des octets d'image pour l'envoi : tels quels si format supporté et
/// taille acceptable, sinon décodage + ré-encodage compressé.
pub(crate) fn prepare_image_bytes(bytes: Vec<u8>) -> Result<(Vec<u8>, String), RucherError> {
    if let Some(mime) = image_mime_from_magic(&bytes)
        && bytes.len() <= MAX_UPLOAD_BYTES
    {
        return Ok((bytes, mime.to_owned()));
    }
    let image = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|_| RucherError::msg("format d'image non pris en charge (PNG, JPEG, GIF, WebP)"))?
        .decode()
        .map_err(|_| {
            RucherError::msg("format d'image non pris en charge (PNG, JPEG, GIF, WebP)")
        })?;
    compress_image(image)
}

/// Prépare une image RGBA du presse-papiers pour l'envoi.
pub(crate) fn prepare_rgba_image(
    width: usize,
    height: usize,
    rgba: Vec<u8>,
) -> Result<(Vec<u8>, String), RucherError> {
    if width == 0 || height == 0 {
        return Err(RucherError::msg("image vide"));
    }
    let expected = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| RucherError::msg("dimensions d'image incohérentes"))?;
    if rgba.len() != expected {
        return Err(RucherError::msg(format!(
            "données d'image incohérentes ({width}x{height} en RGBA)"
        )));
    }
    let buffer = image::ImageBuffer::from_raw(
        u32::try_from(width).map_err(|_| RucherError::msg("dimensions d'image incohérentes"))?,
        u32::try_from(height).map_err(|_| RucherError::msg("dimensions d'image incohérentes"))?,
        rgba,
    )
    .ok_or_else(|| RucherError::msg("données d'image incohérentes"))?;
    compress_image(DynamicImage::ImageRgba8(buffer))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Ok(value) = u8::from_str_radix(&input[index + 1..index + 3], 16)
        {
            decoded.push(value);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Convertit une URI `file://` en chemin local (`/C:/` → `C:/` sous Windows).
fn normalize_file_uri(token: &str) -> String {
    if token.len() < 7
        || !token
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
    {
        return token.to_owned();
    }
    let decoded = percent_decode(&token[7..]);
    #[cfg(windows)]
    {
        let bytes = decoded.as_bytes();
        if bytes.len() >= 4
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
        {
            return decoded[1..].to_owned();
        }
    }
    decoded
}

/// Déplie les échappements d'espaces/guillemets (`\ `, `\"`, `\'`, `\\`).
fn unescape_path(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(next) = chars.next()
        {
            if matches!(next, ' ' | '"' | '\'' | '\\') {
                result.push(next);
            } else {
                result.push(ch);
                result.push(next);
            }
        } else {
            result.push(ch);
        }
    }
    result
}

/// Découpe une ligne en jetons en respectant guillemets et espaces échappés.
fn tokenize_line(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(active_quote) = quote {
            if ch == active_quote {
                quote = None;
            } else if ch == '\\'
                && matches!(chars.peek(), Some(&next) if next == active_quote || next == '\\' || next == ' ')
            {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            } else {
                current.push(ch);
            }
            in_token = true;
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                in_token = true;
            }
            '\\' if matches!(chars.peek(), Some(&next) if matches!(next, ' ' | '"' | '\'' | '\\')) =>
            {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                in_token = true;
            }
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            _ => {
                current.push(ch);
                in_token = true;
            }
        }
    }
    if in_token {
        tokens.push(current);
    }
    tokens
}

fn strip_call_operator(line: &str) -> &str {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix('&')
        && rest.starts_with(char::is_whitespace)
    {
        rest.trim_start()
    } else {
        trimmed
    }
}

/// Normalise le texte entier comme candidat chemin unique (cité, échappé, `&`, `file://`).
fn normalize_whole_path(text: &str) -> String {
    let mut candidate = strip_call_operator(text.trim());
    let first = candidate.chars().next();
    let last = candidate.chars().next_back();
    if candidate.len() >= 2
        && first.is_some()
        && first == last
        && matches!(first, Some('"') | Some('\''))
    {
        candidate = &candidate[1..candidate.len() - 1];
    }
    normalize_file_uri(&unescape_path(candidate))
}

fn is_existing_image_path(path: &str) -> bool {
    let path = Path::new(path);
    if !path.is_file() {
        return false;
    }
    if let Some(extension) = path.extension().and_then(|ext| ext.to_str()) {
        let lower = extension.to_ascii_lowercase();
        if ["png", "jpg", "jpeg", "gif", "webp", "bmp"].contains(&lower.as_str()) {
            return true;
        }
    }
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let mut header = [0_u8; 16];
    match file.read(&mut header) {
        Ok(count) => image_mime_from_magic(&header[..count]).is_some(),
        Err(_) => false,
    }
}

/// Extrait les chemins d'images existants d'un texte collé/glissé-déposé.
///
/// Ne renvoie rien sauf si tous les candidats sont des images existantes :
/// un texte quelconque reste alors inséré comme texte dans le composer.
pub(crate) fn extract_image_paths(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let whole = normalize_whole_path(trimmed);
    if is_existing_image_path(&whole) {
        return vec![whole];
    }
    let mut candidates = Vec::new();
    for line in text.lines() {
        let line = strip_call_operator(line);
        if line.is_empty() {
            continue;
        }
        for token in tokenize_line(line) {
            candidates.push(normalize_file_uri(&token));
        }
    }
    if !candidates.is_empty() && candidates.iter().all(|c| is_existing_image_path(c)) {
        candidates
    } else {
        Vec::new()
    }
}

/// Le modèle du thread sélectionné accepte-t-il les images ?
pub(crate) async fn model_supports_images(app: &mut App, client: &Client) -> bool {
    let Some(thread) = app.selected_thread() else {
        return false;
    };
    let provider_id = thread.provider_id.clone();
    let model_id = thread.model_id.clone();
    let project_id = thread.project_id;

    let find_model = |models: &[rucher_protocol::ModelInfo]| {
        models
            .iter()
            .find(|model| model.id == model_id)
            .map(|model| model.supports_images)
    };
    // 1. Sources dynamiques d'abord : un modèle statique à `false` (ex. modèle
    //    par défaut ACP) ne doit pas masquer la capacité réelle de l'agent.
    let mut found: Option<bool> = None;
    if let Some(models) = app.model_catalogs.get(&provider_id) {
        found = find_model(models);
    }
    if found.is_none()
        && app
            .providers
            .get(app.new_thread.provider)
            .is_some_and(|provider| provider.id == provider_id)
    {
        found = find_model(&app.new_thread_models);
    }
    if found.is_none()
        && app
            .providers
            .get(app.thread_settings.provider)
            .is_some_and(|provider| provider.id == provider_id)
    {
        found = find_model(&app.thread_settings.models);
    }
    if let Some(supports) = found {
        return supports;
    }

    // 2. Modèles statiques du provider : un `true` explicite suffit.
    let static_found: Option<bool> = app
        .providers
        .iter()
        .find(|provider| provider.id == provider_id)
        .and_then(|provider| find_model(&provider.capabilities.models));
    if static_found == Some(true) {
        return true;
    }
    let static_first_supports = app
        .providers
        .iter()
        .find(|provider| provider.id == provider_id)
        .and_then(|provider| provider.capabilities.models.first())
        .map(|model| model.supports_images);
    let fallback = static_found.or(static_first_supports).unwrap_or(false);

    // 3. Catalogue déjà récupéré (modèle absent) : pas de nouvel RPC.
    if app.model_catalogs.contains_key(&provider_id) {
        return fallback;
    }

    // 4. Catalogue dynamique du provider, récupéré une fois et mis en cache.
    let params = rucher_protocol::ProviderModelsParams {
        provider_id: provider_id.clone(),
        project_id,
    };
    let fetched = match params_value(&params) {
        Ok(value) => {
            fetch_json::<rucher_protocol::ProviderModelsResult>(
                client,
                Method::ProviderModels,
                Some(value),
            )
            .await
        }
        Err(err) => {
            app.error(format!("Paramètres invalides: {err}"));
            Err(err)
        }
    };
    if let Ok(result) = fetched {
        let supports = find_model(&result.models);
        app.model_catalogs
            .insert(provider_id.clone(), result.models);
        if let Some(supports) = supports {
            return supports;
        }
    }

    fallback
}

/// Upload une image préparée et pousse la pièce jointe dans le composer.
pub(crate) async fn upload_image(
    _app: &mut App,
    client: &Client,
    bytes: Vec<u8>,
    _mime: &str,
    label: Option<String>,
) -> Result<MessageAttachment, RucherError> {
    // Encodage base64 (jusqu'à 8 Mio) hors de la boucle d'UI.
    let label_for_encode = label.clone();
    let params = tokio::task::spawn_blocking(move || rucher_protocol::AttachmentUploadParams {
        data: BASE64_STANDARD.encode(bytes),
        label: label_for_encode,
    })
    .await
    .map_err(|err| RucherError::msg(format!("encodage de l'image: {err}")))?;
    let result: rucher_protocol::AttachmentUploadResult = fetch_json(
        client,
        Method::AttachmentUpload,
        Some(params_value(&params)?),
    )
    .await?;
    Ok(MessageAttachment::Image {
        blob: result.blob,
        mime_type: result.mime_type,
        label,
        size: result.size,
    })
}

async fn upload_and_chip(
    app: &mut App,
    client: &Client,
    bytes: Vec<u8>,
    mime: &str,
    label: Option<String>,
    display_label: &str,
) -> bool {
    match upload_image(app, client, bytes, mime, label).await {
        Ok(attachment) => {
            app.composer.chips.push(attachment);
            app.success(format!("Image jointe : {display_label}"));
            true
        }
        Err(err) => {
            app.error(format!("Envoi de l'image impossible : {err}"));
            false
        }
    }
}

/// Lit et prépare le fichier image `path` ; erreurs affichées via `app.error`.
/// La lecture disque, le décodage et la compression tournent sur un thread
/// bloquant (`spawn_blocking`) pour ne pas geler la boucle d'UI.
async fn prepare_file_image(
    app: &mut App,
    path: &str,
) -> Option<(Vec<u8>, String, Option<String>)> {
    let label = Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let path_owned = path.to_owned();
    let prepared = tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(&path_owned)
            .map_err(|err| RucherError::msg(format!("Lecture de l'image impossible : {err}")))?;
        prepare_image_bytes(bytes)
    })
    .await;
    match prepared {
        Ok(Ok((bytes, mime))) => Some((bytes, mime, label)),
        Ok(Err(err)) => {
            app.error(err.to_string());
            None
        }
        Err(err) => {
            app.error(format!("Préparation de l'image impossible : {err}"));
            None
        }
    }
}

/// Joint le fichier image `path` depuis le presse-papiers/glisser-déposer.
pub(crate) async fn attach_image_file(app: &mut App, client: &Client, path: &str) {
    if !model_supports_images(app, client).await {
        app.composer.chips.push(MessageAttachment::File {
            path: path.to_owned(),
            label: None,
        });
        app.info("Images non prises en charge par ce modèle : le chemin est joint comme fichier.");
        return;
    }
    if let Some((prepared, mime, label)) = prepare_file_image(app, path).await {
        let display_label = label.clone().unwrap_or_else(|| "image".to_owned());
        upload_and_chip(app, client, prepared, &mime, label, &display_label).await;
    }
}

/// Joint les images `paths` au composer (conversion à l'envoi d'un texte ne
/// contenant que des chemins d'images, ex. glisser-déposer Windows sans
/// bracketed paste). Vérifie la capacité du modèle une seule fois ; retourne
/// `true` si au moins une image a été jointe.
pub(crate) async fn attach_image_paths_on_send(
    app: &mut App,
    client: &Client,
    paths: &[String],
) -> bool {
    if !model_supports_images(app, client).await {
        return false;
    }
    let mut attached = false;
    for path in paths {
        if let Some((prepared, mime, label)) = prepare_file_image(app, path).await {
            let display_label = label.clone().unwrap_or_else(|| "image".to_owned());
            if upload_and_chip(app, client, prepared, &mime, label, &display_label).await {
                attached = true;
            }
        }
    }
    attached
}

/// Joint une image RGBA lue dans le presse-papiers.
async fn attach_clipboard_image(
    app: &mut App,
    client: &Client,
    width: usize,
    height: usize,
    rgba: Vec<u8>,
) {
    if !model_supports_images(app, client).await {
        app.error("Le modèle sélectionné ne prend pas en charge les images");
        return;
    }
    // Compression de l'image du presse-papiers hors de la boucle d'UI.
    let prepared =
        tokio::task::spawn_blocking(move || prepare_rgba_image(width, height, rgba)).await;
    let (prepared, mime) = match prepared {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(err)) => {
            app.error(err.to_string());
            return;
        }
        Err(err) => {
            app.error(format!("Préparation de l'image impossible : {err}"));
            return;
        }
    };
    upload_and_chip(app, client, prepared, &mime, None, "presse-papiers").await;
}

/// Colle le contenu du presse-papiers : image jointe, texte inséré, ou info si vide.
pub async fn paste_image_clipboard(app: &mut App, client: &Client) {
    match crate::clipboard::read() {
        Ok(crate::clipboard::ClipboardPayload::Image {
            width,
            height,
            rgba,
        }) => attach_clipboard_image(app, client, width, height, rgba).await,
        Ok(crate::clipboard::ClipboardPayload::Text(text)) => {
            app.composer.insert_text(&text);
        }
        Ok(crate::clipboard::ClipboardPayload::Empty) => {
            app.info("Presse-papiers vide");
        }
        Err(err) => app.error(err.to_string()),
    }
}

/// Gère un collage terminal (`Event::Paste`) : chemins d'images glissés-déposés,
/// image du presse-papiers si le collage est vide (Windows Terminal), sinon texte.
pub async fn handle_paste(app: &mut App, text: String, client: &Client) {
    if app.overlay != Overlay::None || app.focus != Focus::Composer {
        return;
    }
    if text.is_empty() {
        if let Ok(crate::clipboard::ClipboardPayload::Image {
            width,
            height,
            rgba,
        }) = crate::clipboard::read()
        {
            attach_clipboard_image(app, client, width, height, rgba).await;
        }
        return;
    }
    let paths = extract_image_paths(&text);
    if !paths.is_empty() {
        for path in &paths {
            attach_image_file(app, client, path).await;
        }
        return;
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    app.composer.insert_text(&normalized);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_image_file(name: &str, bytes: &[u8]) -> (tempfile::TempDir, String) {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        (dir, path.to_string_lossy().into_owned())
    }

    fn small_png() -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(b"contenu-minimal");
        bytes
    }

    #[test]
    fn extract_single_quoted_windows_path_with_spaces() {
        let (_dir, path) = temp_image_file("capture écran.png", &small_png());
        // Chemin Windows entre guillemets (espaces dans le nom).
        let quoted = format!("\"{path}\"");
        assert_eq!(extract_image_paths(&quoted), vec![path.clone()]);
        // Même chemin sans guillemets en texte entier.
        assert_eq!(extract_image_paths(&path), vec![path.clone()]);
    }

    #[test]
    fn extract_file_uri_and_multiple_paths() {
        let (_dir1, png) = temp_image_file("a.png", &small_png());
        let (_dir2, jpg) = temp_image_file("b.jpg", b"\xFF\xD8\xFF\xE0suite");
        // URI file:// avec %20 pour l'espace.
        let (_dir3, spaced) = temp_image_file("c d.png", &small_png());
        let uri = format!("file://{}", spaced.replace(' ', "%20"));
        assert_eq!(extract_image_paths(&uri), vec![spaced.clone()]);
        // Plusieurs chemins sur des lignes différentes.
        let listed = format!("{png}\n{jpg}");
        assert_eq!(extract_image_paths(&listed), vec![png.clone(), jpg.clone()]);
        // Deux chemins cités sur une même ligne.
        let inline = format!("\"{png}\" \"{jpg}\"");
        assert_eq!(extract_image_paths(&inline), vec![png, jpg]);
    }

    #[test]
    fn extract_escaped_spaces_and_powershell_prefix() {
        let (_dir, path) = temp_image_file("e f.png", &small_png());
        let escaped = path.replace(' ', "\\ ");
        assert_eq!(extract_image_paths(&escaped), vec![path.clone()]);
        let powershell = format!("& \"{path}\"");
        assert_eq!(extract_image_paths(&powershell), vec![path]);
    }

    #[test]
    fn extract_plain_text_or_missing_file_is_empty() {
        assert!(extract_image_paths("bonjour le monde").is_empty());
        assert!(extract_image_paths("").is_empty());
        assert!(extract_image_paths("C:\\images\\inexistante.png").is_empty());
        // Un candidat non-image annule l'ensemble.
        let (_dir, png) = temp_image_file("a.png", &small_png());
        assert!(extract_image_paths(&format!("regarde {png}")).is_empty());
    }

    #[test]
    fn prepare_small_png_is_returned_as_is() {
        let bytes = small_png();
        let (prepared, mime) = prepare_image_bytes(bytes.clone()).unwrap();
        assert_eq!(prepared, bytes);
        assert_eq!(mime, "image/png");
    }

    #[test]
    fn prepare_unknown_magic_is_rejected() {
        let err = prepare_image_bytes(b"ceci n'est pas une image".to_vec()).unwrap_err();
        assert!(
            err.to_string()
                .contains("format d'image non pris en charge"),
            "{err}"
        );
    }
}
