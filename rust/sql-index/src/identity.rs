use unicode_normalization::UnicodeNormalization;

pub(crate) fn slugify(name: &str) -> String {
    let ascii: String = name.to_lowercase().nfkd().filter(char::is_ascii).collect();
    let mut slug = String::new();
    for part in ascii
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
    {
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(part);
    }
    slug.truncate(60);
    if slug.is_empty() {
        "empty".to_owned()
    } else {
        slug
    }
}
