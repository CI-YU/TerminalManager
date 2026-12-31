//! 辨識 `http://` 與 `https://` 網址。

use std::ops::Range;

/// 找出文字中的網址，以字元位置表示。
pub fn find(text: &[char]) -> Vec<Range<usize>> {
    let starts = |i: usize, s: &str| {
        s.chars().enumerate().all(|(n, c)| text.get(i + n).is_some_and(|t| t.eq_ignore_ascii_case(&c)))
    };
    let mut found = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let scheme = ["https://", "http://"].into_iter().find(|s| starts(i, s));
        let Some(scheme) = scheme.filter(|_| i == 0 || !text[i - 1].is_alphanumeric()) else {
            i += 1;
            continue;
        };
        let body = i + scheme.len();
        let mut end = body;
        while end < text.len() && is_url_char(text[end]) {
            end += 1;
        }
        end = trim_end(&text[i..end]) + i;
        if end > body {
            found.push(i..end);
        }
        i = end.max(i + 1);
    }
    found
}

fn is_url_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c)
}

/// 去掉句尾標點，以及沒有對應開頭的右括號。
fn trim_end(url: &[char]) -> usize {
    let mut end = url.len();
    while end > 0 {
        let count = |c| url[..end].iter().filter(|x| **x == c).count();
        let drop = match url[end - 1] {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' => true,
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            _ => false,
        };
        if !drop {
            break;
        }
        end -= 1;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        find(&chars).into_iter().map(|r| chars[r].iter().collect()).collect()
    }

    #[test]
    fn finds_urls_and_trims_punctuation() {
        assert_eq!(urls("看 https://a.tw/x?y=1#z。好"), ["https://a.tw/x?y=1#z"]);
        assert_eq!(urls("(http://a.b/c_(d)), http://e.f."), ["http://a.b/c_(d)", "http://e.f"]);
        assert_eq!(urls("ftp://x https:// xhttp://a file:///x"), Vec::<String>::new());
    }
}
