//! The include and exclude variables of one scope: global (`""`) or one sink (`"STDERR_"`).

use crate::condition::Condition;
use crate::diagnostics::Diagnostics;
use crate::RegexDialect;

pub(crate) struct PatternVariables {
    /// (variable as shown in diagnostics, pattern)
    include: Vec<(String, String)>,
    exclude: Vec<(String, String)>,
}

impl PatternVariables {
    /// INCLUDE and EXCLUDE after `start`, by name and by prefix.
    pub fn read(
        start: &str,
        get: &dyn Fn(&str) -> Option<String>,
        with_prefix: &dyn Fn(&str) -> Vec<(String, String)>,
        display: &dyn Fn(&str) -> String,
    ) -> Self {
        let mut scope = [Vec::new(), Vec::new()];
        for (i, kind) in ["INCLUDE", "EXCLUDE"].into_iter().enumerate() {
            let base = format!("{start}{kind}");
            let found = with_prefix(&format!("{base}_"));
            if let Some(plain) = get(&base) {
                scope[i].push((display(&base), plain));
            }
            scope[i].extend(
                found
                    .into_iter()
                    .map(|(name, value)| (display(&name), value)),
            );
        }
        let [include, exclude] = scope;
        Self { include, exclude }
    }

    /// The variables that set a pattern; an empty value disables a variable.
    pub fn variables(&self) -> Vec<&str> {
        self.include
            .iter()
            .chain(&self.exclude)
            .filter(|(_, p)| !p.is_empty())
            .map(|(v, _)| v.as_str())
            .collect()
    }

    pub fn vetoes(&self, _d: &Diagnostics, _dialect: RegexDialect) -> Vec<Vec<Condition>> {
        unreachable!("checked with has(Profile::Patterns)")
    }

    pub fn exclude_vetoes(&self, _d: &Diagnostics, _dialect: RegexDialect) -> Vec<Vec<Condition>> {
        unreachable!("checked with has(Profile::Patterns)")
    }

    pub fn include_conditions(&self, _d: &Diagnostics, _dialect: RegexDialect) -> Vec<Condition> {
        unreachable!("checked with has(Profile::Patterns)")
    }
}
