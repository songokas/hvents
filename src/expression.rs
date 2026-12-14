use core::{cmp::Ordering, fmt};

use serde_json::Value;

use crate::events::comparison::order;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Gt,
    Lte,
    Gte,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Literal(Value),
    Name(String),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Compare(Box<Expr>, CompareOp, Box<Expr>),
}

/// Where and why an expression could not be read, the column starts at 1
#[derive(Debug, PartialEq)]
pub struct ParseError {
    pub column: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at column {}", self.message, self.column)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(Value),
    Text(String),
    Name(String),
    LeftParen,
    RightParen,
    Op(CompareOp),
    And,
    Or,
    Not,
    True,
    False,
    Null,
    End,
}

impl Token {
    fn describe(&self) -> String {
        match self {
            Token::Number(n) => format!("number {n}"),
            Token::Text(s) => format!("text \"{s}\""),
            Token::Name(n) => format!("name {n}"),
            Token::LeftParen => "'('".to_string(),
            Token::RightParen => "')'".to_string(),
            Token::Op(op) => format!("'{}'", op.symbol()),
            Token::And => "'and'".to_string(),
            Token::Or => "'or'".to_string(),
            Token::Not => "'not'".to_string(),
            Token::True => "'true'".to_string(),
            Token::False => "'false'".to_string(),
            Token::Null => "'null'".to_string(),
            Token::End => "the end".to_string(),
        }
    }
}

impl CompareOp {
    fn symbol(self) -> &'static str {
        match self {
            CompareOp::Eq => "==",
            CompareOp::Ne => "!=",
            CompareOp::Lt => "<",
            CompareOp::Gt => ">",
            CompareOp::Lte => "<=",
            CompareOp::Gte => ">=",
        }
    }
}

fn error<T>(column: usize, message: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError {
        column,
        message: message.into(),
    })
}

fn tokenize(source: &str) -> Result<Vec<(Token, usize)>, ParseError> {
    let chars: Vec<char> = source.chars().collect();
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let column = i + 1;
        let next = chars.get(i + 1).copied();
        match c {
            c if c.is_whitespace() => i += 1,
            '(' => {
                tokens.push((Token::LeftParen, column));
                i += 1;
            }
            ')' => {
                tokens.push((Token::RightParen, column));
                i += 1;
            }
            '"' | '\'' => {
                let mut text = String::new();
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return error(column, "string is not closed"),
                        Some('\\') => match chars.get(i + 1) {
                            Some(&escaped) => {
                                text.push(escaped);
                                i += 2;
                            }
                            None => return error(column, "string is not closed"),
                        },
                        Some(&ch) if ch == c => {
                            i += 1;
                            break;
                        }
                        Some(&ch) => {
                            text.push(ch);
                            i += 1;
                        }
                    }
                }
                tokens.push((Token::Text(text), column));
            }
            '=' if next == Some('=') => {
                tokens.push((Token::Op(CompareOp::Eq), column));
                i += 2;
            }
            '=' => return error(column, "use == to compare"),
            '!' if next == Some('=') => {
                tokens.push((Token::Op(CompareOp::Ne), column));
                i += 2;
            }
            '!' => return error(column, "unexpected '!', use not or !="),
            '<' | '>' => {
                let with_equals = next == Some('=');
                let op = match (c, with_equals) {
                    ('<', false) => CompareOp::Lt,
                    ('<', true) => CompareOp::Lte,
                    (_, false) => CompareOp::Gt,
                    (_, true) => CompareOp::Gte,
                };
                tokens.push((Token::Op(op), column));
                i += if with_equals { 2 } else { 1 };
            }
            '-' | '0'..='9' => {
                let start = i;
                if c == '-' {
                    i += 1;
                    if !chars.get(i).is_some_and(char::is_ascii_digit) {
                        return error(column, "unexpected '-', a number is expected after it");
                    }
                }
                while chars.get(i).is_some_and(char::is_ascii_digit) {
                    i += 1;
                }
                let mut decimal = false;
                if chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(char::is_ascii_digit)
                {
                    decimal = true;
                    i += 1;
                    while chars.get(i).is_some_and(char::is_ascii_digit) {
                        i += 1;
                    }
                }
                let text: String = chars[start..i].iter().collect();
                let number = match decimal {
                    false => text.parse::<i64>().map(Value::from).ok(),
                    true => text.parse::<f64>().map(Value::from).ok(),
                };
                match number {
                    Some(n) => tokens.push((Token::Number(n), column)),
                    None => return error(column, format!("{text} is not a valid number")),
                }
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while chars.get(i).copied().is_some_and(is_word) {
                    i += 1;
                }
                let mut dotted = false;
                while chars.get(i) == Some(&'.') && chars.get(i + 1).copied().is_some_and(is_word) {
                    dotted = true;
                    i += 1;
                    while chars.get(i).copied().is_some_and(is_word) {
                        i += 1;
                    }
                }
                let word: String = chars[start..i].iter().collect();
                let token = match (dotted, word.as_str()) {
                    (false, "and") => Token::And,
                    (false, "or") => Token::Or,
                    (false, "not") => Token::Not,
                    (false, "true") => Token::True,
                    (false, "false") => Token::False,
                    (false, "null") => Token::Null,
                    _ => Token::Name(word),
                };
                tokens.push((token, column));
            }
            other => return error(column, format!("unexpected character '{other}'")),
        }
    }
    tokens.push((Token::End, chars.len() + 1));
    Ok(tokens)
}

struct Parser {
    tokens: Vec<(Token, usize)>,
    position: usize,
}

impl Parser {
    fn peek(&self) -> &(Token, usize) {
        &self.tokens[self.position.min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) -> (Token, usize) {
        let token = self.peek().clone();
        self.position += 1;
        token
    }

    fn or(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.and()?;
        while self.peek().0 == Token::Or {
            self.advance();
            left = Expr::Or(Box::new(left), Box::new(self.and()?));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.not()?;
        while self.peek().0 == Token::And {
            self.advance();
            left = Expr::And(Box::new(left), Box::new(self.not()?));
        }
        Ok(left)
    }

    fn not(&mut self) -> Result<Expr, ParseError> {
        if self.peek().0 == Token::Not {
            self.advance();
            return Ok(Expr::Not(Box::new(self.not()?)));
        }
        self.compare()
    }

    fn compare(&mut self) -> Result<Expr, ParseError> {
        let left = self.primary()?;
        let Token::Op(op) = self.peek().0.clone() else {
            return Ok(left);
        };
        self.advance();
        let right = self.primary()?;
        if let (Token::Op(_), column) = self.peek() {
            return error(*column, "comparisons can not be chained, use and");
        }
        Ok(Expr::Compare(Box::new(left), op, Box::new(right)))
    }

    fn primary(&mut self) -> Result<Expr, ParseError> {
        let (token, column) = self.advance();
        Ok(match token {
            Token::Number(n) => Expr::Literal(n),
            Token::Text(s) => Expr::Literal(Value::String(s)),
            Token::True => Expr::Literal(Value::Bool(true)),
            Token::False => Expr::Literal(Value::Bool(false)),
            Token::Null => Expr::Literal(Value::Null),
            Token::Name(name) => Expr::Name(name),
            Token::LeftParen => {
                let inner = self.or()?;
                match self.advance() {
                    (Token::RightParen, _) => inner,
                    (other, column) => {
                        return error(
                            column,
                            format!("expected ')' but found {}", other.describe()),
                        );
                    }
                }
            }
            Token::End => return error(column, "expected a value but the expression ends"),
            other => return error(column, format!("unexpected {}", other.describe())),
        })
    }
}

/// Parsing, evaluating and dropping an expression recurse as deep as it is
/// nested, a limit keeps any text from overflowing the stack
const MAX_TOKENS: usize = 1000;

pub fn parse(source: &str) -> Result<Expr, ParseError> {
    let tokens = tokenize(source)?;
    if let Some((_, column)) = tokens.get(MAX_TOKENS) {
        return error(*column, "the expression is too long");
    }
    let mut parser = Parser {
        tokens,
        position: 0,
    };
    let expr = parser.or()?;
    match parser.peek() {
        (Token::End, _) => Ok(expr),
        (other, column) => error(*column, format!("unexpected {}", other.describe())),
    }
}

fn compare(left: &Value, op: CompareOp, right: &Value) -> bool {
    let equal = if left.is_null() || right.is_null() {
        left.is_null() && right.is_null()
    } else {
        order(left, right) == Some(Ordering::Equal)
    };
    match op {
        CompareOp::Eq => equal,
        CompareOp::Ne => !equal,
        _ if left.is_null() || right.is_null() => false,
        CompareOp::Lt => order(left, right) == Some(Ordering::Less),
        CompareOp::Gt => order(left, right) == Some(Ordering::Greater),
        CompareOp::Lte => matches!(order(left, right), Some(Ordering::Less | Ordering::Equal)),
        CompareOp::Gte => matches!(
            order(left, right),
            Some(Ordering::Greater | Ordering::Equal)
        ),
    }
}

impl Expr {
    /// `names` gives the value of a name, `Null` when it is not known
    pub fn eval(&self, names: &dyn Fn(&str) -> Value) -> Result<bool, String> {
        self.boolean(names)
    }

    fn boolean(&self, names: &dyn Fn(&str) -> Value) -> Result<bool, String> {
        match self.value(names)? {
            Value::Bool(b) => Ok(b),
            other => Err(format!("expected true or false but found {other}")),
        }
    }

    fn value(&self, names: &dyn Fn(&str) -> Value) -> Result<Value, String> {
        Ok(match self {
            Expr::Literal(v) => v.clone(),
            Expr::Name(name) => names(name),
            Expr::Not(e) => Value::Bool(!e.boolean(names)?),
            Expr::And(a, b) => Value::Bool(a.boolean(names)? && b.boolean(names)?),
            Expr::Or(a, b) => Value::Bool(a.boolean(names)? || b.boolean(names)?),
            Expr::Compare(a, op, b) => {
                Value::Bool(compare(&a.value(names)?, *op, &b.value(names)?))
            }
        })
    }

    /// Every name used, once, in the order of first use
    pub fn names(&self) -> Vec<String> {
        fn collect(expr: &Expr, found: &mut Vec<String>) {
            match expr {
                Expr::Literal(_) => (),
                Expr::Name(name) => {
                    if !found.contains(name) {
                        found.push(name.clone());
                    }
                }
                Expr::Not(e) => collect(e, found),
                Expr::And(a, b) | Expr::Or(a, b) | Expr::Compare(a, _, b) => {
                    collect(a, found);
                    collect(b, found);
                }
            }
        }
        let mut found = Vec::new();
        collect(self, &mut found);
        found
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn eval(source: &str, values: Value) -> Result<bool, String> {
        let expr = parse(source).unwrap_or_else(|e| panic!("{source}: {e}"));
        expr.eval(&|name| values.get(name).cloned().unwrap_or(Value::Null))
    }

    fn truth(source: &str, values: Value) -> bool {
        eval(source, values).unwrap_or_else(|e| panic!("{source}: {e}"))
    }

    #[test]
    fn test_parse_forms() {
        for source in [
            "a == 1",
            "a != \"x\"",
            "a < 20.5 and b == 'on'",
            "a or b and c",
            "not a",
            "not (a == 1)",
            "not a == 1",
            "(a or b) and c",
            "x.y.1 >= -3",
            "true",
            "null == a",
        ] {
            assert!(parse(source).is_ok(), "{source}");
        }
        // and binds tighter than or
        let expr = parse("a or b and c").unwrap();
        assert!(matches!(expr, Expr::Or(_, right) if matches!(*right, Expr::And(..))));
    }

    #[test]
    fn test_keywords_are_whole_words() {
        for name in [
            "android",
            "order",
            "notify",
            "nothing",
            "or_else",
            "true_value",
        ] {
            let expr = parse(&format!("{name} == 1")).unwrap();
            assert!(
                matches!(&expr, Expr::Compare(left, _, _) if **left == Expr::Name(name.to_string())),
                "{name}"
            );
        }
    }

    #[test]
    fn test_parse_errors() {
        for (source, column) in [
            ("", 1),
            ("a <", 4),
            ("a < b < c", 7),
            ("a == \"x", 6),
            ("(a == 1", 8),
            ("a == 1)", 7),
            ("a $ 1", 3),
            ("and", 1),
            ("a == == b", 6),
            ("a = 1", 3),
        ] {
            let error = parse(source).unwrap_err();
            assert_eq!(error.column, column, "{source}: {error}");
            assert!(!error.message.is_empty(), "{source}");
        }
        assert!(parse("a < b < c").unwrap_err().message.contains("chain"));
        assert!(parse("a == \"x").unwrap_err().message.contains("string"));
    }

    #[test]
    fn test_eval_comparison() {
        assert!(truth("a < 15", json!({"a": "9"})));
        assert!(truth("a == 21", json!({"a": "21.0"})));
        assert!(truth("a == 'off'", json!({"a": "off"})));
        assert!(!truth("a == 'off'", json!({"a": "on"})));
        assert!(truth("a == true", json!({"a": true})));
        assert!(truth("a <= 5 and a >= 5", json!({"a": 5})));
    }

    #[test]
    fn test_eval_null_rules() {
        assert!(truth("null == null", json!({})));
        assert!(truth("a == null", json!({})));
        assert!(!truth("a == 1", json!({})));
        assert!(truth("a != 1", json!({})));
        assert!(!truth("a != null", json!({})));
        for op in ["<", ">", "<=", ">="] {
            assert!(!truth(&format!("a {op} 1"), json!({})), "{op}");
            assert!(!truth(&format!("1 {op} a"), json!({})), "{op}");
        }
    }

    #[test]
    fn test_eval_logic() {
        for (a, b) in [(true, true), (true, false), (false, true), (false, false)] {
            let values = json!({"a": a, "b": b});
            assert_eq!(truth("a and b", values.clone()), a && b);
            assert_eq!(truth("a or b", values.clone()), a || b);
            assert_eq!(truth("not a", values), !a);
        }
    }

    #[test]
    fn test_eval_short_circuits() {
        let expr = parse("false and x < 1").unwrap();
        assert_eq!(expr.eval(&|_| panic!("x must not be read")), Ok(false));
        let expr = parse("true or x < 1").unwrap();
        assert_eq!(expr.eval(&|_| panic!("x must not be read")), Ok(true));
    }

    #[test]
    fn test_eval_needs_booleans() {
        assert!(eval("1 and true", json!({})).is_err());
        assert!(eval("false or 'x'", json!({})).is_err());
        assert!(eval("1", json!({})).is_err());
        assert!(eval("a", json!({"a": "yes"})).is_err());
        assert!(eval("not 1", json!({})).is_err());
    }

    #[test]
    fn test_names() {
        let expr = parse("a == 1 and (b or a)").unwrap();
        assert_eq!(expr.names(), ["a", "b"]);
        let expr = parse("data.room == 'x' or state.a.b > 1").unwrap();
        assert_eq!(expr.names(), ["data.room", "state.a.b"]);
    }
}
