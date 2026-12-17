//! XPath 1.0 over a [`Document`]: every axis but `namespace`, every node test, predicates, the operators and the core
//! function library. Variables and the functions of extensions such as EXSLT are not supported.
//!
//! As in libxml2, a name without a prefix matches only elements without a namespace, so an element in a default
//! namespace needs `local-name()` or a prefix. HTML elements have no namespace.

use std::rc::Rc;

use crate::dom::{Data, Document, Id, NodeRef};
use crate::xml::common_namespace;

/// The result of an expression.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// In document order, without duplicates
    Nodes(Vec<NodeRef>),
    Boolean(bool),
    Number(f64),
    String(String),
}

/// What an expression does with a prefix that the document and the call do not declare.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Unknown {
    /// It matches nothing
    #[default]
    Ignore,
    /// It stands for its well-known namespace, or `urn:mock:<prefix>`, as for documents that use it undeclared
    Auto,
    /// It is an error
    Strict,
}

/// The prefixes that an expression can use.
#[derive(Clone, Debug, Default)]
pub struct Namespaces {
    pub prefixes: Vec<(String, String)>,
    pub unknown: Unknown,
}

impl Namespaces {
    /// Those of the call first, then those of the document.
    pub fn with_document(&self, document: &Document) -> Namespaces {
        let mut namespaces = self.clone();
        for (prefix, uri) in document.namespaces() {
            if !namespaces.prefixes.iter().any(|(known, _)| **known == *prefix) {
                namespaces.prefixes.push((prefix.to_string(), uri.to_string()));
            }
        }
        namespaces
    }

    /// The namespace of a prefix; None if it matches nothing.
    fn resolve(&self, prefix: &str) -> Result<Option<String>, String> {
        if let Some((_, uri)) = self.prefixes.iter().find(|(known, _)| known == prefix) {
            return Ok(Some(uri.clone()));
        }
        match (prefix, self.unknown) {
            ("xml", _) | (_, Unknown::Auto) => Ok(Some(common_namespace(prefix))),
            (_, Unknown::Ignore) => Ok(None),
            (_, Unknown::Strict) => Err(format!("undefined namespace prefix '{prefix}'")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Namespace,
    Parent,
    Preceding,
    PrecedingSibling,
    Self_,
}

impl Axis {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "ancestor" => Axis::Ancestor,
            "ancestor-or-self" => Axis::AncestorOrSelf,
            "attribute" => Axis::Attribute,
            "child" => Axis::Child,
            "descendant" => Axis::Descendant,
            "descendant-or-self" => Axis::DescendantOrSelf,
            "following" => Axis::Following,
            "following-sibling" => Axis::FollowingSibling,
            "namespace" => Axis::Namespace,
            "parent" => Axis::Parent,
            "preceding" => Axis::Preceding,
            "preceding-sibling" => Axis::PrecedingSibling,
            "self" => Axis::Self_,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Test {
    /// `*`
    Any,
    /// `prefix:*`
    AnyIn(String),
    /// `prefix:local` or `local`
    Name(Option<String>, String),
    Node,
    Text,
    Comment,
    Instruction(Option<String>),
}

#[derive(Clone, Debug)]
struct Step {
    axis: Axis,
    test: Test,
    predicates: Vec<Expr>,
}

#[derive(Clone, Debug)]
enum Start {
    Root,
    Context,
    Expr(Box<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
}

#[derive(Clone, Debug)]
enum Expr {
    Or(Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Compare(Comparison, Box<Expr>, Box<Expr>),
    Arithmetic(Arithmetic, Box<Expr>, Box<Expr>),
    Negate(Box<Expr>),
    Union(Box<Expr>, Box<Expr>),
    Path(Start, Vec<Step>),
    Filter(Box<Expr>, Vec<Expr>),
    Literal(String),
    Number(f64),
    Function(Function, Vec<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Function {
    Last,
    Position,
    Count,
    Id,
    LocalName,
    NamespaceUri,
    Name,
    String,
    Concat,
    StartsWith,
    Contains,
    SubstringBefore,
    SubstringAfter,
    Substring,
    StringLength,
    NormalizeSpace,
    Translate,
    Boolean,
    Not,
    True,
    False,
    Lang,
    Number,
    Sum,
    Floor,
    Ceiling,
    Round,
}

impl Function {
    /// The function and the least and the most arguments.
    fn named(name: &str) -> Option<(Self, usize, usize)> {
        use Function::*;
        Some(match name {
            "last" => (Last, 0, 0),
            "position" => (Position, 0, 0),
            "count" => (Count, 1, 1),
            "id" => (Id, 1, 1),
            "local-name" => (LocalName, 0, 1),
            "namespace-uri" => (NamespaceUri, 0, 1),
            "name" => (Name, 0, 1),
            "string" => (String, 0, 1),
            "concat" => (Concat, 2, usize::MAX),
            "starts-with" => (StartsWith, 2, 2),
            "contains" => (Contains, 2, 2),
            "substring-before" => (SubstringBefore, 2, 2),
            "substring-after" => (SubstringAfter, 2, 2),
            "substring" => (Substring, 2, 3),
            "string-length" => (StringLength, 0, 1),
            "normalize-space" => (NormalizeSpace, 0, 1),
            "translate" => (Translate, 3, 3),
            "boolean" => (Boolean, 1, 1),
            "not" => (Not, 1, 1),
            "true" => (True, 0, 0),
            "false" => (False, 0, 0),
            "lang" => (Lang, 1, 1),
            "number" => (Number, 0, 1),
            "sum" => (Sum, 1, 1),
            "floor" => (Floor, 1, 1),
            "ceiling" => (Ceiling, 1, 1),
            "round" => (Round, 1, 1),
            _ => return None,
        })
    }
}

// Tokens

#[derive(Clone, Debug, PartialEq)]
enum Token {
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
    Dot,
    DotDot,
    At,
    Comma,
    Slash,
    DoubleSlash,
    Pipe,
    Plus,
    Minus,
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    /// `*` as multiplication
    Multiply,
    And,
    Or,
    Mod,
    Div,
    NameTest(Test),
    NodeType(String),
    Function(String),
    Axis(Axis),
    Literal(String),
    Number(f64),
}

impl Token {
    /// Whether an operator may follow the token: then `*` multiplies and a name is an operator.
    fn ends_operand(&self) -> bool {
        matches!(
            self,
            Token::RightParen
                | Token::RightBracket
                | Token::Dot
                | Token::DotDot
                | Token::NameTest(_)
                | Token::Literal(_)
                | Token::Number(_)
        )
    }
}

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '\u{B7}')
}

fn tokenize(text: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens: Vec<Token> = vec![];
    let mut at = 0;
    let skip_space = |mut at: usize| {
        while at < chars.len() && chars[at].is_whitespace() {
            at += 1;
        }
        at
    };
    let name_at = |mut at: usize| {
        let start = at;
        if at < chars.len() && is_name_start(chars[at]) {
            at += 1;
            while at < chars.len() && is_name_char(chars[at]) {
                at += 1;
            }
        }
        (chars[start..at].iter().collect::<String>(), at)
    };
    loop {
        at = skip_space(at);
        let Some(&c) = chars.get(at) else {
            break;
        };
        let next = chars.get(at + 1).copied();
        let operator_expected = tokens.last().is_some_and(Token::ends_operand);
        let (token, length) = match c {
            '(' => (Token::LeftParen, 1),
            ')' => (Token::RightParen, 1),
            '[' => (Token::LeftBracket, 1),
            ']' => (Token::RightBracket, 1),
            '@' => (Token::At, 1),
            ',' => (Token::Comma, 1),
            '|' => (Token::Pipe, 1),
            '+' => (Token::Plus, 1),
            '-' => (Token::Minus, 1),
            '=' => (Token::Equal, 1),
            '!' if next == Some('=') => (Token::NotEqual, 2),
            '<' if next == Some('=') => (Token::LessOrEqual, 2),
            '<' => (Token::Less, 1),
            '>' if next == Some('=') => (Token::GreaterOrEqual, 2),
            '>' => (Token::Greater, 1),
            '/' if next == Some('/') => (Token::DoubleSlash, 2),
            '/' => (Token::Slash, 1),
            '.' if next == Some('.') => (Token::DotDot, 2),
            '.' if !next.is_some_and(|c| c.is_ascii_digit()) => (Token::Dot, 1),
            '*' if operator_expected => (Token::Multiply, 1),
            '*' => (Token::NameTest(Test::Any), 1),
            '"' | '\'' => {
                let end = chars[at + 1..]
                    .iter()
                    .position(|other| *other == c)
                    .ok_or("a literal is not closed")?;
                let literal = chars[at + 1..at + 1 + end].iter().collect();
                (Token::Literal(literal), end + 2)
            }
            '0'..='9' | '.' => {
                let mut end = at;
                while end < chars.len() && chars[end].is_ascii_digit() {
                    end += 1;
                }
                if end < chars.len() && chars[end] == '.' {
                    end += 1;
                    while end < chars.len() && chars[end].is_ascii_digit() {
                        end += 1;
                    }
                }
                let number: String = chars[at..end].iter().collect();
                let number = number.parse().map_err(|_| format!("invalid number '{number}'"))?;
                (Token::Number(number), end - at)
            }
            '$' => return Err("variables are not supported".to_owned()),
            c if is_name_start(c) => {
                let (name, mut end) = name_at(at);
                if operator_expected {
                    let token = match name.as_str() {
                        "and" => Token::And,
                        "or" => Token::Or,
                        "mod" => Token::Mod,
                        "div" => Token::Div,
                        _ => return Err(format!("'{name}' where an operator was expected")),
                    };
                    tokens.push(token);
                    at = end;
                    continue;
                }
                // A QName, `prefix:*`, or an axis before `::`
                let mut prefix = None;
                let mut local = name.clone();
                if chars.get(end) == Some(&':') && chars.get(end + 1) != Some(&':') {
                    if chars.get(end + 1) == Some(&'*') {
                        tokens.push(Token::NameTest(Test::AnyIn(name)));
                        at = end + 2;
                        continue;
                    }
                    let (second, second_end) = name_at(end + 1);
                    if second.is_empty() {
                        return Err(format!("an invalid name after '{name}:'"));
                    }
                    prefix = Some(name.clone());
                    local = second;
                    end = second_end;
                }
                let after = skip_space(end);
                let token = match chars.get(after) {
                    Some(':') if prefix.is_none() && chars.get(after + 1) == Some(&':') => {
                        let axis = Axis::named(&name).ok_or_else(|| format!("unknown axis '{name}'"))?;
                        tokens.push(Token::Axis(axis));
                        at = after + 2;
                        continue;
                    }
                    Some('(') if prefix.is_none() && matches!(name.as_str(), "comment" | "text" | "node") => {
                        Token::NodeType(name)
                    }
                    Some('(') if prefix.is_none() && name == "processing-instruction" => Token::NodeType(name),
                    Some('(') => match &prefix {
                        Some(prefix) => return Err(format!("unknown function '{prefix}:{local}'")),
                        None => Token::Function(name),
                    },
                    _ => Token::NameTest(Test::Name(prefix, local)),
                };
                tokens.push(token);
                at = end;
                continue;
            }
            c => return Err(format!("unexpected '{c}'")),
        };
        tokens.push(token);
        at += length;
    }
    Ok(tokens)
}

// Parsing

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn take(&mut self, token: &Token) -> bool {
        let found = self.peek() == Some(token);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, token: Token) -> Result<(), String> {
        match self.take(&token) {
            true => Ok(()),
            false => Err(format!("expected {token:?}")),
        }
    }

    fn expr(&mut self) -> Result<Expr, String> {
        let mut left = self.and()?;
        while self.take(&Token::Or) {
            left = Expr::Or(Box::new(left), Box::new(self.and()?));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut left = self.equality()?;
        while self.take(&Token::And) {
            left = Expr::And(Box::new(left), Box::new(self.equality()?));
        }
        Ok(left)
    }

    fn equality(&mut self) -> Result<Expr, String> {
        let mut left = self.relational()?;
        loop {
            let comparison = match self.peek() {
                Some(Token::Equal) => Comparison::Equal,
                Some(Token::NotEqual) => Comparison::NotEqual,
                _ => return Ok(left),
            };
            self.at += 1;
            left = Expr::Compare(comparison, Box::new(left), Box::new(self.relational()?));
        }
    }

    fn relational(&mut self) -> Result<Expr, String> {
        let mut left = self.additive()?;
        loop {
            let comparison = match self.peek() {
                Some(Token::Less) => Comparison::Less,
                Some(Token::LessOrEqual) => Comparison::LessOrEqual,
                Some(Token::Greater) => Comparison::Greater,
                Some(Token::GreaterOrEqual) => Comparison::GreaterOrEqual,
                _ => return Ok(left),
            };
            self.at += 1;
            left = Expr::Compare(comparison, Box::new(left), Box::new(self.additive()?));
        }
    }

    fn additive(&mut self) -> Result<Expr, String> {
        let mut left = self.multiplicative()?;
        loop {
            let operator = match self.peek() {
                Some(Token::Plus) => Arithmetic::Add,
                Some(Token::Minus) => Arithmetic::Subtract,
                _ => return Ok(left),
            };
            self.at += 1;
            left = Expr::Arithmetic(operator, Box::new(left), Box::new(self.multiplicative()?));
        }
    }

    fn multiplicative(&mut self) -> Result<Expr, String> {
        let mut left = self.unary()?;
        loop {
            let operator = match self.peek() {
                Some(Token::Multiply) => Arithmetic::Multiply,
                Some(Token::Div) => Arithmetic::Divide,
                Some(Token::Mod) => Arithmetic::Modulo,
                _ => return Ok(left),
            };
            self.at += 1;
            left = Expr::Arithmetic(operator, Box::new(left), Box::new(self.unary()?));
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        match self.take(&Token::Minus) {
            true => Ok(Expr::Negate(Box::new(self.unary()?))),
            false => self.union(),
        }
    }

    fn union(&mut self) -> Result<Expr, String> {
        let mut left = self.path()?;
        while self.take(&Token::Pipe) {
            left = Expr::Union(Box::new(left), Box::new(self.path()?));
        }
        Ok(left)
    }

    fn path(&mut self) -> Result<Expr, String> {
        let primary = matches!(
            self.peek(),
            Some(Token::LeftParen | Token::Literal(_) | Token::Number(_) | Token::Function(_))
        );
        if !primary {
            return self.location_path();
        }
        let primary = self.primary()?;
        let predicates = self.predicates()?;
        let filter = match predicates.is_empty() {
            true => primary,
            false => Expr::Filter(Box::new(primary), predicates),
        };
        let mut steps = vec![];
        match self.peek() {
            Some(Token::Slash) => self.at += 1,
            Some(Token::DoubleSlash) => {
                self.at += 1;
                steps.push(descendant_or_self());
            }
            _ => return Ok(filter),
        }
        self.relative_path(&mut steps)?;
        Ok(Expr::Path(Start::Expr(Box::new(filter)), steps))
    }

    fn location_path(&mut self) -> Result<Expr, String> {
        let mut steps = vec![];
        let start = match self.peek() {
            Some(Token::Slash) => {
                self.at += 1;
                if !self.step_follows() {
                    return Ok(Expr::Path(Start::Root, steps));
                }
                Start::Root
            }
            Some(Token::DoubleSlash) => {
                self.at += 1;
                steps.push(descendant_or_self());
                Start::Root
            }
            _ => Start::Context,
        };
        self.relative_path(&mut steps)?;
        Ok(Expr::Path(start, steps))
    }

    fn step_follows(&self) -> bool {
        matches!(
            self.peek(),
            Some(Token::Dot | Token::DotDot | Token::At | Token::NameTest(_) | Token::NodeType(_) | Token::Axis(_))
        )
    }

    fn relative_path(&mut self, steps: &mut Vec<Step>) -> Result<(), String> {
        loop {
            let step = self.step()?;
            // `//name` without a positional predicate is `descendant::name`, which needs no node per element
            let shortcut = step.axis == Axis::Child && step.predicates.is_empty();
            match steps.last() {
                Some(last) if shortcut && is_descendant_or_self(last) => {
                    steps.pop();
                    steps.push(Step {
                        axis: Axis::Descendant,
                        ..step
                    });
                }
                _ => steps.push(step),
            }
            match self.peek() {
                Some(Token::Slash) => self.at += 1,
                Some(Token::DoubleSlash) => {
                    self.at += 1;
                    steps.push(descendant_or_self());
                }
                _ => return Ok(()),
            }
        }
    }

    fn step(&mut self) -> Result<Step, String> {
        let axis = match self.peek().cloned() {
            Some(Token::Dot) => {
                self.at += 1;
                return Ok(Step {
                    axis: Axis::Self_,
                    test: Test::Node,
                    predicates: vec![],
                });
            }
            Some(Token::DotDot) => {
                self.at += 1;
                return Ok(Step {
                    axis: Axis::Parent,
                    test: Test::Node,
                    predicates: vec![],
                });
            }
            Some(Token::At) => {
                self.at += 1;
                Axis::Attribute
            }
            Some(Token::Axis(axis)) => {
                self.at += 1;
                axis
            }
            _ => Axis::Child,
        };
        if axis == Axis::Namespace {
            return Err("the namespace axis is not supported".to_owned());
        }
        let test = match self.peek().cloned() {
            Some(Token::NameTest(test)) => {
                self.at += 1;
                test
            }
            Some(Token::NodeType(kind)) => {
                self.at += 1;
                self.expect(Token::LeftParen)?;
                let test = match kind.as_str() {
                    "node" => Test::Node,
                    "text" => Test::Text,
                    "comment" => Test::Comment,
                    _ => match self.peek().cloned() {
                        Some(Token::Literal(target)) => {
                            self.at += 1;
                            Test::Instruction(Some(target))
                        }
                        _ => Test::Instruction(None),
                    },
                };
                self.expect(Token::RightParen)?;
                test
            }
            Some(token) => return Err(format!("unexpected {token:?}")),
            None => return Err("the expression ends where a step was expected".to_owned()),
        };
        Ok(Step {
            axis,
            test,
            predicates: self.predicates()?,
        })
    }

    fn predicates(&mut self) -> Result<Vec<Expr>, String> {
        let mut predicates = vec![];
        while self.take(&Token::LeftBracket) {
            predicates.push(self.expr()?);
            self.expect(Token::RightBracket)?;
        }
        Ok(predicates)
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let token = self.peek().cloned();
        self.at += 1;
        match token {
            Some(Token::LeftParen) => {
                let expr = self.expr()?;
                self.expect(Token::RightParen)?;
                Ok(expr)
            }
            Some(Token::Literal(literal)) => Ok(Expr::Literal(literal)),
            Some(Token::Number(number)) => Ok(Expr::Number(number)),
            Some(Token::Function(name)) => {
                let (function, least, most) =
                    Function::named(&name).ok_or_else(|| format!("unknown function '{name}'"))?;
                self.expect(Token::LeftParen)?;
                let mut arguments = vec![];
                if !self.take(&Token::RightParen) {
                    loop {
                        arguments.push(self.expr()?);
                        if self.take(&Token::RightParen) {
                            break;
                        }
                        self.expect(Token::Comma)?;
                    }
                }
                if arguments.len() < least || arguments.len() > most {
                    return Err(format!("{name}() with {} arguments", arguments.len()));
                }
                Ok(Expr::Function(function, arguments))
            }
            _ => Err("expected an expression".to_owned()),
        }
    }
}

fn descendant_or_self() -> Step {
    Step {
        axis: Axis::DescendantOrSelf,
        test: Test::Node,
        predicates: vec![],
    }
}

fn is_descendant_or_self(step: &Step) -> bool {
    step.axis == Axis::DescendantOrSelf && step.test == Test::Node && step.predicates.is_empty()
}

/// A compiled expression.
#[derive(Clone, Debug)]
pub struct XPath {
    expr: Rc<Expr>,
    /// The prefixes of its name tests, which must be known with `Unknown::Strict`
    prefixes: Rc<[String]>,
}

impl XPath {
    /// Compiles an expression; the error says what is wrong.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.contains('\0') {
            return Err("the expression has a NUL character".to_owned());
        }
        let tokens = tokenize(text)?;
        let mut prefixes: Vec<String> = vec![];
        for token in &tokens {
            if let Token::NameTest(Test::Name(Some(prefix), _) | Test::AnyIn(prefix)) = token
                && !prefixes.contains(prefix)
            {
                prefixes.push(prefix.clone());
            }
        }
        let mut parser = Parser { tokens, at: 0 };
        if parser.tokens.is_empty() {
            return Err("the expression is empty".to_owned());
        }
        let expr = parser.expr()?;
        if let Some(token) = parser.peek() {
            return Err(format!("unexpected {token:?}"));
        }
        Ok(Self {
            expr: Rc::new(expr),
            prefixes: prefixes.into(),
        })
    }

    /// Evaluates the expression with the root of the document as the context node.
    pub fn evaluate(&self, document: &Document, namespaces: &Namespaces) -> Result<Value, String> {
        self.evaluate_at(document, namespaces, NodeRef::Node(Document::ROOT))
    }

    /// Evaluates the expression with this context node.
    pub fn evaluate_at(&self, document: &Document, namespaces: &Namespaces, node: NodeRef) -> Result<Value, String> {
        for prefix in self.prefixes.iter() {
            namespaces.resolve(prefix)?;
        }
        let evaluation = Evaluation { document, namespaces };
        evaluation.eval(&self.expr, node, 1, 1)
    }
}

struct Evaluation<'a> {
    document: &'a Document,
    namespaces: &'a Namespaces,
}

impl Evaluation<'_> {
    fn eval(&self, expr: &Expr, node: NodeRef, position: usize, size: usize) -> Result<Value, String> {
        let eval = |expr: &Expr| self.eval(expr, node, position, size);
        Ok(match expr {
            Expr::Or(left, right) => Value::Boolean(self.boolean(eval(left)?) || self.boolean(eval(right)?)),
            Expr::And(left, right) => Value::Boolean(self.boolean(eval(left)?) && self.boolean(eval(right)?)),
            Expr::Compare(comparison, left, right) => {
                Value::Boolean(self.compare(*comparison, eval(left)?, eval(right)?))
            }
            Expr::Arithmetic(operator, left, right) => {
                let (left, right) = (self.number(eval(left)?), self.number(eval(right)?));
                Value::Number(match operator {
                    Arithmetic::Add => left + right,
                    Arithmetic::Subtract => left - right,
                    Arithmetic::Multiply => left * right,
                    Arithmetic::Divide => left / right,
                    Arithmetic::Modulo => left % right,
                })
            }
            Expr::Negate(expr) => Value::Number(-self.number(eval(expr)?)),
            Expr::Union(left, right) => {
                let mut nodes = self.nodes(eval(left)?)?;
                nodes.extend(self.nodes(eval(right)?)?);
                Value::Nodes(sorted(nodes))
            }
            Expr::Path(start, steps) => {
                let mut nodes = match start {
                    Start::Root => vec![NodeRef::Node(Document::ROOT)],
                    Start::Context => vec![node],
                    Start::Expr(expr) => self.nodes(eval(expr)?)?,
                };
                for step in steps {
                    nodes = self.step(step, &nodes)?;
                }
                Value::Nodes(nodes)
            }
            Expr::Filter(expr, predicates) => {
                let mut nodes = self.nodes(eval(expr)?)?;
                for predicate in predicates {
                    nodes = self.filter(predicate, nodes)?;
                }
                Value::Nodes(nodes)
            }
            Expr::Literal(literal) => Value::String(literal.clone()),
            Expr::Number(number) => Value::Number(*number),
            Expr::Function(function, arguments) => self.function(*function, arguments, node, position, size)?,
        })
    }

    fn nodes(&self, value: Value) -> Result<Vec<NodeRef>, String> {
        match value {
            Value::Nodes(nodes) => Ok(nodes),
            _ => Err("a path or a predicate applies to a value that is no node-set".to_owned()),
        }
    }

    fn step(&self, step: &Step, input: &[NodeRef]) -> Result<Vec<NodeRef>, String> {
        let mut output = vec![];
        for &node in input {
            let mut selected = vec![];
            self.axis(step.axis, node, &mut |candidate| {
                if self.matches(step, candidate)? {
                    selected.push(candidate);
                }
                Ok(())
            })?;
            for predicate in &step.predicates {
                selected = self.filter(predicate, selected)?;
            }
            output.extend(selected);
        }
        let reverse = matches!(
            step.axis,
            Axis::Ancestor | Axis::AncestorOrSelf | Axis::Preceding | Axis::PrecedingSibling
        );
        if input.len() > 1 || reverse {
            output = sorted(output);
        }
        Ok(output)
    }

    /// Keeps the nodes for which a predicate holds; a number is a position, from 1, in the order of the nodes.
    fn filter(&self, predicate: &Expr, nodes: Vec<NodeRef>) -> Result<Vec<NodeRef>, String> {
        let size = nodes.len();
        let mut kept = vec![];
        for (index, node) in nodes.into_iter().enumerate() {
            let keep = match self.eval(predicate, node, index + 1, size)? {
                Value::Number(number) => number == (index + 1) as f64,
                value => self.boolean(value),
            };
            if keep {
                kept.push(node);
            }
        }
        Ok(kept)
    }

    /// Calls `visit` with the nodes of an axis, in its order: reverse axes go back from the node.
    fn axis(
        &self,
        axis: Axis,
        node: NodeRef,
        visit: &mut dyn FnMut(NodeRef) -> Result<(), String>,
    ) -> Result<(), String> {
        let document = self.document;
        let (id, attribute) = match node {
            NodeRef::Node(id) => (id, false),
            NodeRef::Attribute(id, _) => (id, true),
        };
        let parent = match attribute {
            true => Some(id),
            false => document.node(id).parent,
        };
        match axis {
            Axis::Self_ => visit(node)?,
            Axis::Child | Axis::Descendant | Axis::DescendantOrSelf | Axis::Attribute if attribute => {
                if axis == Axis::DescendantOrSelf {
                    visit(node)?;
                }
            }
            Axis::Child => {
                for child in document.children(id) {
                    visit(NodeRef::Node(child))?;
                }
            }
            Axis::Descendant | Axis::DescendantOrSelf => {
                if axis == Axis::DescendantOrSelf {
                    visit(node)?;
                }
                for descendant in document.descendants(id) {
                    visit(NodeRef::Node(descendant))?;
                }
            }
            Axis::Attribute => {
                if let Some(element) = document.element(id) {
                    for index in 0..element.attributes.len() {
                        visit(NodeRef::Attribute(id, index as u32))?;
                    }
                }
            }
            Axis::Parent => {
                if let Some(parent) = parent {
                    visit(NodeRef::Node(parent))?;
                }
            }
            Axis::Ancestor | Axis::AncestorOrSelf => {
                if axis == Axis::AncestorOrSelf {
                    visit(node)?;
                }
                let mut current = parent;
                while let Some(ancestor) = current {
                    visit(NodeRef::Node(ancestor))?;
                    current = document.node(ancestor).parent;
                }
            }
            Axis::FollowingSibling | Axis::PrecedingSibling if attribute => {}
            Axis::FollowingSibling => {
                let mut current = document.node(id).next;
                while let Some(sibling) = current {
                    visit(NodeRef::Node(sibling))?;
                    current = document.node(sibling).next;
                }
            }
            Axis::PrecedingSibling => {
                let mut current = document.node(id).previous;
                while let Some(sibling) = current {
                    visit(NodeRef::Node(sibling))?;
                    current = document.node(sibling).previous;
                }
            }
            Axis::Following => {
                let start = match attribute {
                    true => id + 1,
                    false => document.node(id).end,
                };
                for following in start..document.len() {
                    visit(NodeRef::Node(following))?;
                }
            }
            Axis::Preceding => {
                // Every node before it that is no ancestor, going back
                let mut ancestors = vec![];
                let mut current = parent;
                while let Some(ancestor) = current {
                    ancestors.push(ancestor);
                    current = document.node(ancestor).parent;
                }
                for preceding in (0..id).rev() {
                    if !ancestors.contains(&preceding) {
                        visit(NodeRef::Node(preceding))?;
                    }
                }
            }
            Axis::Namespace => return Err("the namespace axis is not supported".to_owned()),
        }
        Ok(())
    }

    fn matches(&self, step: &Step, node: NodeRef) -> Result<bool, String> {
        let document = self.document;
        // The principal node type of the attribute axis is the attribute, of the others the element
        let name = match node {
            NodeRef::Attribute(id, index) => {
                let attribute = &document.element(id).expect("an element").attributes[index as usize];
                (step.axis == Axis::Attribute).then_some(&attribute.name)
            }
            NodeRef::Node(id) => match &document.node(id).data {
                Data::Element(element) if step.axis != Axis::Attribute => Some(&element.name),
                _ => None,
            },
        };
        let namespace = |prefix: &str| self.namespaces.resolve(prefix);
        Ok(match &step.test {
            Test::Node => true,
            Test::Any => name.is_some(),
            Test::AnyIn(prefix) => match (name, namespace(prefix)?) {
                (Some(name), Some(uri)) => name.namespace.as_deref() == Some(uri.as_str()),
                _ => false,
            },
            Test::Name(prefix, local) => match (name, prefix) {
                (Some(name), _) if *name.local != **local => false,
                (Some(name), None) => name.namespace.is_none(),
                (Some(name), Some(prefix)) => match namespace(prefix)? {
                    Some(uri) => name.namespace.as_deref() == Some(uri.as_str()),
                    None => false,
                },
                (None, _) => false,
            },
            Test::Text => matches!(node, NodeRef::Node(id) if matches!(document.node(id).data, Data::Text(_))),
            Test::Comment => matches!(node, NodeRef::Node(id) if matches!(document.node(id).data, Data::Comment(_))),
            Test::Instruction(target) => match node {
                NodeRef::Node(id) => match &document.node(id).data {
                    Data::Instruction { target: actual, .. } => target.as_ref().is_none_or(|target| target == actual),
                    _ => false,
                },
                NodeRef::Attribute(..) => false,
            },
        })
    }

    fn compare(&self, comparison: Comparison, left: Value, right: Value) -> bool {
        let strings = |nodes: &[NodeRef]| -> Vec<Value> {
            let values = nodes
                .iter()
                .map(|node| Value::String(self.document.string_value(*node)));
            values.collect()
        };
        match (left, right) {
            (Value::Nodes(left), Value::Nodes(right)) => {
                let right = strings(&right);
                strings(&left)
                    .iter()
                    .any(|left| right.iter().any(|right| self.atomic(comparison, left, right)))
            }
            (Value::Nodes(nodes), Value::Boolean(boolean)) => {
                self.atomic(comparison, &Value::Boolean(!nodes.is_empty()), &Value::Boolean(boolean))
            }
            (Value::Boolean(boolean), Value::Nodes(nodes)) => {
                self.atomic(comparison, &Value::Boolean(boolean), &Value::Boolean(!nodes.is_empty()))
            }
            (Value::Nodes(nodes), other) => strings(&nodes).iter().any(|left| self.atomic(comparison, left, &other)),
            (other, Value::Nodes(nodes)) => strings(&nodes)
                .iter()
                .any(|right| self.atomic(comparison, &other, right)),
            (left, right) => self.atomic(comparison, &left, &right),
        }
    }

    /// Compares values that are no node-sets.
    fn atomic(&self, comparison: Comparison, left: &Value, right: &Value) -> bool {
        let numbers = || (self.number(left.clone()), self.number(right.clone()));
        match comparison {
            Comparison::Equal | Comparison::NotEqual => {
                let equal = match (left, right) {
                    (Value::Boolean(_), _) | (_, Value::Boolean(_)) => {
                        self.boolean(left.clone()) == self.boolean(right.clone())
                    }
                    (Value::Number(_), _) | (_, Value::Number(_)) => {
                        let (left, right) = numbers();
                        return match comparison {
                            Comparison::Equal => left == right,
                            _ => left != right,
                        };
                    }
                    _ => self.string(left.clone()) == self.string(right.clone()),
                };
                equal == (comparison == Comparison::Equal)
            }
            Comparison::Less => numbers().0 < numbers().1,
            Comparison::LessOrEqual => numbers().0 <= numbers().1,
            Comparison::Greater => numbers().0 > numbers().1,
            Comparison::GreaterOrEqual => numbers().0 >= numbers().1,
        }
    }

    pub fn boolean(&self, value: Value) -> bool {
        match value {
            Value::Nodes(nodes) => !nodes.is_empty(),
            Value::Boolean(boolean) => boolean,
            Value::Number(number) => number != 0.0 && !number.is_nan(),
            Value::String(string) => !string.is_empty(),
        }
    }

    pub fn number(&self, value: Value) -> f64 {
        match value {
            Value::Boolean(boolean) => f64::from(u8::from(boolean)),
            Value::Number(number) => number,
            value => parse_number(&self.string(value)),
        }
    }

    pub fn string(&self, value: Value) -> String {
        match value {
            Value::Nodes(nodes) => nodes
                .first()
                .map(|node| self.document.string_value(*node))
                .unwrap_or_default(),
            Value::Boolean(boolean) => boolean.to_string(),
            Value::Number(number) => format_number(number),
            Value::String(string) => string,
        }
    }

    fn function(
        &self,
        function: Function,
        arguments: &[Expr],
        node: NodeRef,
        position: usize,
        size: usize,
    ) -> Result<Value, String> {
        let argument = |index: usize| -> Result<Value, String> { self.eval(&arguments[index], node, position, size) };
        let string = |index: usize| -> Result<String, String> {
            match arguments.get(index) {
                Some(_) => Ok(self.string(argument(index)?)),
                None => Ok(self.document.string_value(node)),
            }
        };
        let number = |index: usize| -> Result<f64, String> { Ok(self.number(argument(index)?)) };
        // The first node of the argument, or the context node
        let first = |index: usize| -> Result<Option<NodeRef>, String> {
            match arguments.get(index) {
                Some(_) => Ok(self.nodes(argument(index)?)?.first().copied()),
                None => Ok(Some(node)),
            }
        };
        Ok(match function {
            Function::Last => Value::Number(size as f64),
            Function::Position => Value::Number(position as f64),
            Function::Count => Value::Number(self.nodes(argument(0)?)?.len() as f64),
            Function::Id => Value::Nodes(vec![]),
            Function::LocalName | Function::NamespaceUri | Function::Name => {
                let Some(node) = first(0)? else {
                    return Ok(Value::String(String::new()));
                };
                let name = match node {
                    NodeRef::Attribute(id, index) => {
                        Some(&self.document.element(id).expect("an element").attributes[index as usize].name)
                    }
                    NodeRef::Node(id) => match &self.document.node(id).data {
                        Data::Element(element) => Some(&element.name),
                        Data::Instruction { target, .. } if function != Function::NamespaceUri => {
                            return Ok(Value::String(target.clone()));
                        }
                        _ => None,
                    },
                };
                Value::String(match (function, name) {
                    (_, None) => String::new(),
                    (Function::LocalName, Some(name)) => name.local.to_string(),
                    (Function::NamespaceUri, Some(name)) => name.namespace.as_deref().unwrap_or_default().to_owned(),
                    (_, Some(name)) => name.qualified(),
                })
            }
            Function::String => Value::String(string(0)?),
            Function::Concat => {
                let mut concatenated = String::new();
                for index in 0..arguments.len() {
                    concatenated.push_str(&string(index)?);
                }
                Value::String(concatenated)
            }
            Function::StartsWith => Value::Boolean(string(0)?.starts_with(&string(1)?)),
            Function::Contains => Value::Boolean(string(0)?.contains(&string(1)?)),
            Function::SubstringBefore => {
                let (text, separator) = (string(0)?, string(1)?);
                Value::String(
                    text.find(&separator)
                        .map(|at| text[..at].to_owned())
                        .unwrap_or_default(),
                )
            }
            Function::SubstringAfter => {
                let (text, separator) = (string(0)?, string(1)?);
                let after = text.find(&separator).map(|at| text[at + separator.len()..].to_owned());
                Value::String(after.unwrap_or_default())
            }
            Function::Substring => {
                let text = string(0)?;
                let start = round(number(1)?);
                let end = match arguments.len() {
                    3 => start + round(number(2)?),
                    _ => f64::INFINITY,
                };
                let chars = text.chars().enumerate().filter(|(index, _)| {
                    let at = (*index + 1) as f64;
                    at >= start && at < end
                });
                Value::String(chars.map(|(_, c)| c).collect())
            }
            Function::StringLength => Value::Number(string(0)?.chars().count() as f64),
            Function::NormalizeSpace => {
                let text = string(0)?;
                Value::String(text.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
            }
            Function::Translate => {
                let (text, from, to) = (string(0)?, string(1)?, string(2)?);
                let from: Vec<char> = from.chars().collect();
                let to: Vec<char> = to.chars().collect();
                let translated = text.chars().filter_map(|c| match from.iter().position(|f| *f == c) {
                    Some(index) => to.get(index).copied(),
                    None => Some(c),
                });
                Value::String(translated.collect())
            }
            Function::Boolean => Value::Boolean(self.boolean(argument(0)?)),
            Function::Not => Value::Boolean(!self.boolean(argument(0)?)),
            Function::True => Value::Boolean(true),
            Function::False => Value::Boolean(false),
            Function::Lang => {
                let wanted = string(0)?.to_lowercase();
                Value::Boolean(self.language(node).is_some_and(|language| {
                    let language = language.to_lowercase();
                    language == wanted || language.strip_prefix(&wanted).is_some_and(|rest| rest.starts_with('-'))
                }))
            }
            Function::Number => match arguments.is_empty() {
                true => Value::Number(parse_number(&self.document.string_value(node))),
                false => Value::Number(number(0)?),
            },
            Function::Sum => {
                let nodes = self.nodes(argument(0)?)?;
                let values = nodes
                    .iter()
                    .map(|node| parse_number(&self.document.string_value(*node)));
                Value::Number(values.sum())
            }
            Function::Floor => Value::Number(number(0)?.floor()),
            Function::Ceiling => Value::Number(number(0)?.ceil()),
            Function::Round => Value::Number(round(number(0)?)),
        })
    }

    /// The `xml:lang` of the node or of its nearest ancestor that has one.
    fn language(&self, node: NodeRef) -> Option<&str> {
        let mut current = Some(match node {
            NodeRef::Node(id) | NodeRef::Attribute(id, _) => id,
        });
        while let Some(id) = current {
            if let Some(element) = self.document.element(id) {
                let language = element.attributes.iter().find(|attribute| {
                    &*attribute.name.local == "lang"
                        && attribute.name.namespace.as_deref() == Some(crate::dom::XML_NAMESPACE)
                });
                if let Some(language) = language {
                    return Some(&language.value);
                }
            }
            current = self.document.node(id).parent;
        }
        None
    }
}

fn sorted(mut nodes: Vec<NodeRef>) -> Vec<NodeRef> {
    nodes.sort_unstable_by_key(|node| node.key());
    nodes.dedup();
    nodes
}

/// Rounds as XPath does: halves up, also for negative numbers.
fn round(number: f64) -> f64 {
    if number.is_nan() || number.is_infinite() || number == 0.0 {
        return number;
    }
    if (-0.5..0.0).contains(&number) {
        return -0.0;
    }
    (number + 0.5).floor()
}

/// A number of XPath: optional whitespace, an optional minus, digits with an optional fraction. Anything else is NaN.
pub fn parse_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let valid = !(whole.is_empty() && fraction.is_empty())
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.bytes().all(|b| b.is_ascii_digit())
        && !digits.starts_with('+');
    match valid {
        true => trimmed.parse().unwrap_or(f64::NAN),
        false => f64::NAN,
    }
}

/// A number as XPath writes it: without an exponent, integers without a fraction.
pub fn format_number(number: f64) -> String {
    if number.is_nan() {
        "NaN".to_owned()
    } else if number.is_infinite() {
        match number > 0.0 {
            true => "Infinity".to_owned(),
            false => "-Infinity".to_owned(),
        }
    } else if number == 0.0 {
        "0".to_owned()
    } else {
        number.to_string()
    }
}

/// The value as text: the string-value of each node, or the one value of a number, a boolean or a string.
pub fn texts(document: &Document, value: Value) -> Vec<String> {
    match value {
        Value::Nodes(nodes) => nodes.iter().map(|node| document.string_value(*node)).collect(),
        Value::Boolean(boolean) => vec![boolean.to_string()],
        Value::Number(number) => vec![format_number(number)],
        Value::String(string) => vec![string],
    }
}

/// The nodes of a value; an error that names the type of any other value.
pub fn nodes(value: Value) -> Result<Vec<NodeRef>, String> {
    match value {
        Value::Nodes(nodes) => Ok(nodes),
        Value::Boolean(_) => Err("the expression evaluates to a boolean, not to nodes".to_owned()),
        Value::Number(_) => Err("the expression evaluates to a number, not to nodes".to_owned()),
        Value::String(_) => Err("the expression evaluates to a string, not to nodes".to_owned()),
    }
}

/// The ids of element nodes, for callers that need elements.
pub fn elements(document: &Document, nodes: &[NodeRef]) -> Vec<Id> {
    let elements = nodes.iter().filter_map(|node| match node {
        NodeRef::Node(id) if document.element(*id).is_some() => Some(*id),
        _ => None,
    });
    elements.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(xml: &str, xpath: &str) -> Vec<String> {
        let document = crate::xml::parse(xml).unwrap();
        let namespaces = Namespaces::default().with_document(&document);
        let value = XPath::parse(xpath).unwrap().evaluate(&document, &namespaces).unwrap();
        texts(&document, value)
    }

    const BOOKS: &str = "<catalog><book id=\"1\" price=\"29.99\"><title>A</title><author>X</author></book>\
        <book id=\"2\" price=\"59.99\"><title>B</title><author>Y</author><author>Z</author></book>\
        <!-- c --><?pi data?></catalog>";

    #[test]
    fn selects_paths() {
        assert_eq!(eval(BOOKS, "//title"), ["A", "B"]);
        assert_eq!(eval(BOOKS, "/catalog/book/title"), ["A", "B"]);
        assert_eq!(eval(BOOKS, "catalog/book[2]/author"), ["Y", "Z"]);
        assert_eq!(eval(BOOKS, "//book[@price < 50]/title"), ["A"]);
        assert_eq!(eval(BOOKS, "//book[@id=\"2\"]/title"), ["B"]);
        assert_eq!(eval(BOOKS, "//author[1]"), ["X", "Y"]);
        assert_eq!(eval(BOOKS, "(//author)[last()]"), ["Z"]);
        assert_eq!(eval(BOOKS, "//book/@id"), ["1", "2"]);
        assert_eq!(eval(BOOKS, "//title/text()"), ["A", "B"]);
        assert_eq!(eval(BOOKS, "//title | //author"), ["A", "X", "B", "Y", "Z"]);
        assert_eq!(eval(BOOKS, "//author[. = 'Z']/preceding-sibling::*[1]"), ["Y"]);
        assert_eq!(eval(BOOKS, "//author[. = 'Y']/following::*"), ["Z"]);
        assert_eq!(eval(BOOKS, "//title[. = 'B']/ancestor::*[1]/@id"), ["2"]);
        assert_eq!(eval(BOOKS, "//comment()"), [" c "]);
        assert_eq!(eval(BOOKS, "//processing-instruction('pi')"), ["data"]);
        assert_eq!(eval(BOOKS, "//*[local-name() = 'title']"), ["A", "B"]);
        assert_eq!(eval(BOOKS, "//book[author = 'Z']/title"), ["B"]);
        assert_eq!(eval(BOOKS, "//book[count(author) > 1]/title"), ["B"]);
        assert_eq!(eval(BOOKS, "//book[not(@id = 1)]/title"), ["B"]);
        assert_eq!(eval(BOOKS, "//nothing"), Vec::<String>::new());
    }

    #[test]
    fn computes_values() {
        let orders = "<r><order><total>2</total></order><order><total>3.5</total></order></r>";
        assert_eq!(eval(orders, "count(//order)"), ["2"]);
        assert_eq!(eval(orders, "sum(//order/total)"), ["5.5"]);
        assert_eq!(eval(orders, "boolean(//order)"), ["true"]);
        assert_eq!(eval(orders, "boolean(//missing)"), ["false"]);
        assert_eq!(eval(orders, "string(//order/total)"), ["2"]);
        assert_eq!(eval(orders, "number(//missing)"), ["NaN"]);
        assert_eq!(eval(orders, "1 div 0"), ["Infinity"]);
        assert_eq!(eval(orders, "7 mod 3 * 2 - -1"), ["3"]);
        assert_eq!(eval(orders, "concat('a', 'b', 1)"), ["ab1"]);
        assert_eq!(eval(orders, "substring('12345', 1.5, 2.6)"), ["234"]);
        assert_eq!(eval(orders, "substring('12345', 0, 3)"), ["12"]);
        assert_eq!(eval(orders, "substring-after('a=b', '=')"), ["b"]);
        assert_eq!(eval(orders, "normalize-space('  a   b ')"), ["a b"]);
        assert_eq!(eval(orders, "translate('bar', 'abc', 'ABC')"), ["BAr"]);
        assert_eq!(eval(orders, "round(-2.5)"), ["-2"]);
        assert_eq!(eval(orders, "string-length('zoë')"), ["3"]);
        assert_eq!(eval(orders, "//total[. > 2]"), ["3.5"]);
    }

    #[test]
    fn matches_namespaces() {
        let xml = "<r xmlns:ns=\"urn:x\" xmlns=\"urn:d\"><ns:a>1</ns:a><b>2</b></r>";
        assert_eq!(eval(xml, "//ns:a"), ["1"]);
        assert_eq!(eval(xml, "//ns:*"), ["1"]);
        assert_eq!(eval(xml, "//b"), Vec::<String>::new(), "b is in the default namespace");
        assert_eq!(eval(xml, "//*[local-name() = 'b']"), ["2"]);
        assert_eq!(eval(xml, "namespace-uri(//*[local-name() = 'b'])"), ["urn:d"]);
        assert_eq!(eval(xml, "name(//ns:a)"), ["ns:a"]);
        assert_eq!(eval(xml, "//other:a"), Vec::<String>::new());
    }

    #[test]
    fn rejects_invalid_expressions() {
        for xpath in [
            "//a[",
            "this is not xpath",
            "",
            "//a]",
            "foo()",
            "$x",
            "@",
            "1 +",
            "namespace::*",
            "a::b",
        ] {
            assert!(XPath::parse(xpath).is_err(), "{xpath}");
        }
        for xpath in [
            "/",
            ".",
            "..",
            "*",
            "a/b",
            "-1",
            "a | b",
            "a[b][c]",
            "//a[@b='c' and @d]",
            "child::a",
        ] {
            assert!(XPath::parse(xpath).is_ok(), "{xpath}");
        }
    }

    #[test]
    fn parses_numbers() {
        assert_eq!(parse_number(" 12.5 "), 12.5);
        assert_eq!(parse_number("-.5"), -0.5);
        assert!(parse_number("1e3").is_nan());
        assert!(parse_number("+1").is_nan());
        assert!(parse_number("").is_nan());
        assert_eq!(format_number(-0.0), "0");
        assert_eq!(format_number(1e21), "1000000000000000000000");
    }
}
