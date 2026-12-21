pub(crate) mod answer;
pub(crate) mod embed;
pub(crate) mod ingestion;
pub(crate) mod source_policy;

pub(crate) trait IfEmpty {
    fn if_empty<'a>(&'a self, fallback: &'a str) -> &'a str;
}

impl IfEmpty for str {
    fn if_empty<'a>(&'a self, fallback: &'a str) -> &'a str {
        if self.trim().is_empty() {
            fallback
        } else {
            self
        }
    }
}
