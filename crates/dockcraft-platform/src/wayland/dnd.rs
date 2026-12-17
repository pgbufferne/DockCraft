//! Décodage de `text/uri-list` (RFC 2483) reçu lors d'un glisser-déposer.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// Type MIME des fichiers/dossiers déposés.
pub const URI_LIST: &str = "text/uri-list";

/// `file:///chemin%20avec%20espaces` → `PathBuf`. Ignore les lignes vides, les commentaires (`#`) et tout ce qui
/// n'est pas un `file://` local (`file:///…` ou `file://localhost/…`). Le pourcentage-encodage est décodé en octets
/// bruts : un nom de fichier Unix n'est pas forcément de l'UTF-8.
pub fn parse_uri_list(data: &[u8]) -> Vec<PathBuf> {
    data.split(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .filter_map(|line| {
            let rest = line.strip_prefix(b"file://")?;
            // Après `file://` : hôte (vide ou `localhost`) puis chemin absolu.
            let slash = rest.iter().position(|&b| b == b'/')?;
            let (host, path) = rest.split_at(slash);
            if !host.is_empty() && !host.eq_ignore_ascii_case(b"localhost") {
                return None;
            }
            let decoded = percent_decode(path);
            (!decoded.is_empty()).then(|| PathBuf::from(OsString::from_vec(decoded)))
        })
        .collect()
}

fn percent_decode(s: &[u8]) -> Vec<u8> {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%'
            && i + 2 < s.len()
            && let (Some(h), Some(l)) = (hex(s[i + 1]), hex(s[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_files_and_dirs() {
        let data = b"# commentaire\r\nfile:///home/u/a%20b.txt\r\nfile://localhost/tmp/dossier\r\n\r\nfile:///x/%C3%A9t%C3%A9\r\n";
        assert_eq!(parse_uri_list(data), vec![PathBuf::from("/home/u/a b.txt"), PathBuf::from("/tmp/dossier"), PathBuf::from("/x/été")]);
    }

    #[test]
    fn ignores_remote_and_other_schemes() {
        let data = b"file://serveur/partage/f\nhttps://exemple.org/f\nsmb://h/f\nfile:///ok\n";
        assert_eq!(parse_uri_list(data), vec![PathBuf::from("/ok")]);
    }

    #[test]
    fn keeps_non_utf8_bytes_and_bad_escapes() {
        let got = parse_uri_list(b"file:///a%FFb%zz%4\n");
        assert_eq!(got, vec![PathBuf::from(OsString::from_vec(b"/a\xFFb%zz%4".to_vec()))]);
    }

    #[test]
    fn last_line_without_newline() {
        assert_eq!(parse_uri_list(b"file:///fin"), vec![PathBuf::from("/fin")]);
        assert!(parse_uri_list(b"").is_empty());
    }
}
