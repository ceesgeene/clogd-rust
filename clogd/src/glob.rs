//! The spec's glob: `*` any run, `?` one character; anchored, case-sensitive, Unicode code
//! points, no special meaning for `/`, `.` or `[`.

pub(crate) fn is_glob(s: &str) -> bool {
    s.contains(['*', '?'])
}

pub(crate) fn matches(glob: &str, value: &str) -> bool {
    let p: Vec<char> = glob.chars().collect();
    let v: Vec<char> = value.chars().collect();
    let (mut pi, mut vi) = (0, 0);
    let mut star: Option<usize> = None;
    let mut mark = 0;
    while vi < v.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = vi;
            pi += 1;
        } else if pi < p.len() && (p[pi] == '?' || p[pi] == v[vi]) {
            pi += 1;
            vi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            vi = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(is_glob("a*") && is_glob("a?") && !is_glob("a.b"));
        assert!(matches("my_*", "my_module"));
        assert!(matches("*", ""));
        assert!(matches("a?c", "abc"));
        assert!(matches("a?c", "aéc"));
        assert!(!matches("a?c", "abbc"));
        assert!(matches("*.payment", "orders.payment"));
        assert!(!matches("App*", "app"));
        assert!(matches("a*b*c", "axxbyyc"));
        assert!(!matches("a*b*c", "axxbyy"));
        assert!(matches("LOG_SLACK_*", "LOG_SLACK_URL"));
        assert!(matches("exact", "exact"));
    }
}
