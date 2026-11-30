//! Minimal YAML document model that keeps source line numbers for diagnostics.

use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser};
use yaml_rust2::scanner::{Marker, TScalarStyle};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Str(String),
    Seq(Vec<Node>),
    Map(Vec<(String, Node)>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub value: Value,
    /// 1-based source line; 0 when the node did not come from YAML text.
    pub line: usize,
}

impl Node {
    pub fn as_str(&self) -> Option<&str> {
        match &self.value {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Node> {
        self.entries()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn str_at(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Self::as_str)
    }

    pub fn entries(&self) -> &[(String, Node)] {
        match &self.value {
            Value::Map(entries) => entries,
            _ => &[],
        }
    }

    pub fn items(&self) -> &[Node] {
        match &self.value {
            Value::Seq(items) => items,
            _ => &[],
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self.value, Value::Null)
    }

    pub fn from_json(value: &serde_json::Value) -> Self {
        use serde_json::Value as J;
        let value = match value {
            J::Null => Value::Null,
            J::Bool(b) => Value::Str(b.to_string()),
            J::Number(n) => Value::Str(n.to_string()),
            J::String(s) => Value::Str(s.clone()),
            J::Array(a) => Value::Seq(a.iter().map(Self::from_json).collect()),
            J::Object(o) => Value::Map(
                o.iter()
                    .map(|(k, v)| (k.clone(), Self::from_json(v)))
                    .collect(),
            ),
        };
        Self { value, line: 0 }
    }

    /// Converts to JSON, turning YAML booleans and numbers back into JSON scalars.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value as J;
        match &self.value {
            Value::Null => J::Null,
            Value::Str(s) => match s.as_str() {
                "true" | "True" | "yes" => J::Bool(true),
                "false" | "False" | "no" => J::Bool(false),
                other => other
                    .parse::<i64>()
                    .map(J::from)
                    .or_else(|_| other.parse::<f64>().map(J::from))
                    .unwrap_or_else(|_| J::String(other.into())),
            },
            Value::Seq(items) => J::Array(items.iter().map(Self::to_json).collect()),
            Value::Map(entries) => J::Object(
                entries
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_json()))
                    .collect(),
            ),
        }
    }
}

enum Frame {
    Seq(Vec<Node>, usize),
    Map(Vec<(String, Node)>, Option<String>, usize),
}

#[derive(Default)]
struct Builder {
    stack: Vec<Frame>,
    root: Option<Node>,
    error: Option<(usize, String)>,
}

impl Builder {
    fn push(&mut self, node: Node) {
        match self.stack.last_mut() {
            None => self.root = Some(node),
            Some(Frame::Seq(items, _)) => items.push(node),
            Some(Frame::Map(entries, key, _)) => match key.take() {
                Some(k) => entries.push((k, node)),
                None => {
                    *key = Some(match node.value {
                        Value::Str(k) => k,
                        Value::Null => String::new(),
                        _ => {
                            self.error.get_or_insert_with(|| {
                                (node.line, "mapping keys must be scalars".into())
                            });
                            String::new()
                        }
                    });
                }
            },
        }
    }
}

impl MarkedEventReceiver for Builder {
    fn on_event(&mut self, ev: Event, mark: Marker) {
        let line = mark.line();
        match ev {
            Event::Scalar(text, style, _, _) => {
                let is_null = matches!(style, TScalarStyle::Plain)
                    && matches!(text.as_str(), "" | "~" | "null" | "Null" | "NULL");
                let value = if is_null {
                    Value::Null
                } else {
                    Value::Str(text)
                };
                self.push(Node { value, line });
            }
            Event::SequenceStart(..) => self.stack.push(Frame::Seq(Vec::new(), line)),
            Event::MappingStart(..) => self.stack.push(Frame::Map(Vec::new(), None, line)),
            Event::SequenceEnd | Event::MappingEnd => {
                let (value, line) = match self.stack.pop() {
                    Some(Frame::Seq(items, l)) => (Value::Seq(items), l),
                    Some(Frame::Map(entries, _, l)) => (Value::Map(entries), l),
                    None => return,
                };
                self.push(Node { value, line });
            }
            Event::Alias(_) => {
                self.error
                    .get_or_insert_with(|| (line, "YAML aliases are not supported".into()));
                self.push(Node {
                    value: Value::Null,
                    line,
                });
            }
            _ => {}
        }
    }
}

/// Parses one YAML document. Errors carry a 1-based line number.
pub fn parse(text: &str) -> Result<Node, (usize, String)> {
    let mut builder = Builder::default();
    Parser::new_from_str(text)
        .load(&mut builder, false)
        .map_err(|e| (e.marker().line(), e.info().to_string()))?;
    if let Some(err) = builder.error {
        return Err(err);
    }
    Ok(builder.root.unwrap_or(Node {
        value: Value::Null,
        line: 1,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_line_numbers() {
        let doc = parse("name: X\nscript:\n  installer:\n  - move:\n      src: a\n").unwrap();
        let inst = doc.get("script").unwrap().get("installer").unwrap();
        let mv = inst.items()[0].get("move").unwrap();
        assert_eq!(
            (mv.get("src").unwrap().line, mv.str_at("src")),
            (5, Some("a"))
        );
        assert!(parse("a: [1, 2\nb: c").unwrap_err().0 >= 1);
    }
}
