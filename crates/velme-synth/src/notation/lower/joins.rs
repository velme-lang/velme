//! Apply R-SYNTH-89's rewrites in inference order. An outer rewrite can move every pointer below it.

use super::branches::Saved;
use super::{Bin, Built, Draft, Form, Lambda, Lower, Node, Places, Rejected, Rule, Span, limits};
use velme_ir::{ItemShape, Rewrite, Type};

impl Draft<'_> {
    pub(crate) fn rewrite(&mut self, rewrites: Vec<Rewrite>) -> Result<(), Rejected> {
        if rewrites.is_empty() {
            return Ok(());
        }
        for rewrite in rewrites {
            let pointer = match &rewrite {
                Rewrite::Join(p) | Rewrite::Unwrap(p, _) | Rewrite::Items(p, _) => p,
            };
            let path = pointer.strip_prefix("/body").unwrap_or(pointer).trim_start_matches('/');
            let Some((node, places, depth)) = at(&mut self.built.node, &mut self.built.places, path) else {
                return Err(Rule::Syntax.reject(Span::default()));
            };
            let built = Built {
                node: std::mem::replace(node, Node::Local { name: String::new() }),
                places: std::mem::replace(places, super::note(Span::default())),
            };
            let joined = match rewrite {
                Rewrite::Join(_) => self.lower.join(built)?,
                Rewrite::Unwrap(_, of) => self.lower.present(built, of, depth, false)?,
                Rewrite::Items(_, of) => self.lower.present(built, of, depth, true)?,
            };
            *node = joined.node;
            *places = joined.places;
        }
        if deepest(&self.built.places) > limits::MAX_DEPTH {
            return Err(Rule::Limit.reject(Span::default()));
        }
        Ok(())
    }
}

impl Lower<'_> {
    fn present(&mut self, mut read: Built, of: Type, depth: usize, items: bool) -> Result<Built, Rejected> {
        let span = read.places.span;
        // unwrap_or, at, length and the two lists. A list also needs a map and its parameter read.
        let extra = if items { 7 } else { 5 };
        let height = (1 + deepest(&read.places)).max(if items { 5 } else { 4 });
        if self.nodes + extra > limits::MAX_NODES || depth + height > limits::MAX_DEPTH {
            return Err(Rule::Limit.reject(span));
        }
        let list = if items {
            let param = self.fresh();
            let local = self.plain(Node::Local { name: param.clone() }, span)?;
            Some((std::mem::replace(&mut read, local), param))
        } else {
            None
        };
        let empty = Places {
            span,
            nodes: 1,
            depth: 1,
            ..super::note(span)
        };
        let length = Places {
            span,
            nodes: 2,
            depth: 2,
            children: vec![("args/0".to_owned(), empty.clone())],
            ..super::note(span)
        };
        let default = Places {
            span,
            nodes: 4,
            depth: 3,
            children: vec![("args/0".to_owned(), empty), ("args/1".to_owned(), length)],
            ..super::note(span)
        };
        self.nodes += default.nodes;
        let value = self.make(
            Node::Narrow {
                of: Box::new(read.node),
                default: Box::new(Node::unreachable_default(of)),
            },
            span,
            Form::Other,
            vec![("of".to_owned(), read.places), ("default".to_owned(), default)],
        )?;
        let Some((list, param)) = list else { return Ok(value) };
        self.make(
            Node::Map {
                list: Box::new(list.node),
                func: Lambda {
                    param,
                    body: Box::new(value.node),
                },
                items: ItemShape::default(),
            },
            span,
            Form::Other,
            vec![("list".to_owned(), list.places), ("fn/body".to_owned(), value.places)],
        )
    }

    /// `n = length(xs)`, then a `map` over `range(n + length(ys))` of `at(xs, i) if i < n else at(ys, i - n)`.
    fn join(&mut self, add: Built) -> Result<Built, Rejected> {
        let span = add.places.span;
        let mut children = add.places.children.into_iter().map(|(_, child)| child);
        let (Node::BinaryOp { left, right, .. }, Some(left_places), Some(right_places)) =
            (add.node, children.next(), children.next())
        else {
            return Err(Rule::Syntax.reject(span));
        };
        let mut saved = Saved::default();
        let left = self.save(
            Built {
                node: *left,
                places: left_places,
            },
            &mut saved,
        )?;
        let right = self.save(
            Built {
                node: *right,
                places: right_places,
            },
            &mut saved,
        )?;
        let (left_length, right_length) = (self.copy(&left)?, self.copy(&right)?);
        let length = self.builtin("length", vec![left_length], span)?;
        let n = self.save(length, &mut saved)?;
        let item = self.fresh();

        let start = self.copy(&n)?;
        let more = self.builtin("length", vec![right_length], span)?;
        let total = self.binary(Bin::Add, start, more, span, Form::Other)?;
        let list = self.builtin("range", vec![total], span)?;

        let index = self.plain(Node::Local { name: item.clone() }, span)?;
        let (bound, of_left, of_right) = (self.copy(&n)?, self.copy(&index)?, self.copy(&index)?);
        let first = self.binary(Bin::Lt, index, bound, span, Form::Other)?;
        let then = self.builtin("at", vec![left, of_left], span)?;
        let rest = self.binary(Bin::Sub, of_right, n, span, Form::Other)?;
        let other = self.builtin("at", vec![right, rest], span)?;
        let body = self.condition(first, then, other, span)?;
        let places = vec![("list".to_owned(), list.places), ("fn/body".to_owned(), body.places)];
        let map = Node::Map {
            list: Box::new(list.node),
            func: Lambda {
                param: item,
                body: Box::new(body.node),
            },
            items: ItemShape::default(),
        };
        let map = self.make(map, span, Form::Other, places)?;
        self.with_saved(saved, map, span)
    }
}

fn deepest(places: &Places) -> usize {
    let mut most = 0;
    let mut stack = vec![(places, 1)];
    while let Some((places, depth)) = stack.pop() {
        most = most.max(depth);
        for (suffix, child) in &places.children {
            if suffix.starts_with("fns/") {
                // A function's own place is no node: its body stands where the `letfn`'s does.
                stack.extend(
                    child
                        .children
                        .iter()
                        .filter(|(s, _)| s == "body")
                        .map(|(_, body)| (body, depth + 1)),
                );
            } else {
                stack.push((child, depth + 1));
            }
        }
    }
    most
}

/// The node at `path` with its places, following both trees.
fn at<'b>(
    mut node: &'b mut Node,
    mut places: &'b mut Places,
    mut path: &str,
) -> Option<(&'b mut Node, &'b mut Places, usize)> {
    let mut depth = 0;
    while !path.is_empty() {
        depth += 1;
        let under = |i: usize| {
            let rest = path.strip_prefix(places.children.get(i)?.0.as_str())?;
            (rest.is_empty() || rest.starts_with('/')).then(|| (i, rest.trim_start_matches('/')))
        };
        // The number in a pointer is its child's place, or half of it in a dict: a long `let` isn't searched for each join.
        let count = places.children.len();
        let number = path.split('/').nth(1).and_then(|n| n.parse::<usize>().ok());
        let near = number.into_iter().flat_map(|n| [n, 2 * n, 2 * n + 1]);
        let (index, rest) = near.chain(count.checked_sub(1)).chain(0..count).find_map(under)?;
        let (suffix, child) = places.children.get_mut(index)?;
        node = child_node(node, suffix)?;
        places = child;
        path = rest;
        if suffix.starts_with("fns/") {
            places = places
                .children
                .iter_mut()
                .find(|(s, _)| s == "body")
                .map(|(_, body)| body)?;
            path = path.strip_prefix("body")?.trim_start_matches('/');
        }
    }
    Some((node, places, depth))
}

/// The child of `node` its places call `suffix`.
fn child_node<'n>(node: &'n mut Node, suffix: &str) -> Option<&'n mut Node> {
    let (kind, rest) = suffix.split_once('/').unwrap_or((suffix, ""));
    let index = || rest.split('/').next().and_then(|i| i.parse::<usize>().ok());
    Some(match (node, kind) {
        (Node::Record { fields, .. }, "fields") => fields.get_mut(&rest.replace("~1", "/").replace("~0", "~"))?,
        (Node::List { items, .. }, "items") => items.get_mut(index()?)?,
        (Node::Builtin { args, .. } | Node::Effect { args, .. } | Node::Apply { args, .. }, "args") => {
            args.get_mut(index()?)?
        }
        (Node::FieldGet { of, .. } | Node::Narrow { of, .. }, "of") => of,
        (Node::Narrow { default, .. }, "default") => default,
        (Node::BinaryOp { left, .. }, "left") => left,
        (Node::BinaryOp { right, .. }, "right") => right,
        (Node::UnaryOp { arg, .. }, "arg") => arg,
        (Node::Decode { text, .. }, "text") => text,
        (Node::Let { bind, .. }, "bind") => &mut bind.get_mut(index()?)?.1,
        (Node::Let { body, .. } | Node::LetFn { body, .. }, "body") => body,
        (Node::LetFn { fns, .. }, "fns") => &mut fns.get_mut(index()?)?.body,
        (Node::Condition { cond, .. }, "cond") => cond,
        (Node::Condition { then, .. }, "then") => then,
        (Node::Condition { otherwise, .. }, "else") => otherwise,
        (Node::MapLit { entries, .. }, "entries") => {
            let (key, value) = entries.get_mut(index()?)?;
            if rest.ends_with("/0") { key } else { value }
        }
        (Node::ToMap { func, .. }, "fn") => {
            if rest == "key" {
                &mut func.key
            } else {
                &mut func.value
            }
        }
        (Node::Reduce { func, .. }, "fn") => &mut func.body,
        (Node::Reduce { init, .. }, "init") => init,
        (
            Node::Map { func, .. }
            | Node::GroupBy { func, .. }
            | Node::Filter { func, .. }
            | Node::Find { func, .. }
            | Node::All { func, .. }
            | Node::Any { func, .. },
            "fn",
        )
        | (Node::Sort { key: func, .. }, "key") => &mut func.body,
        (
            Node::Map { list, .. }
            | Node::GroupBy { list, .. }
            | Node::Filter { list, .. }
            | Node::Find { list, .. }
            | Node::All { list, .. }
            | Node::Any { list, .. }
            | Node::Sort { list, .. }
            | Node::Reduce { list, .. }
            | Node::ToMap { list, .. },
            "list",
        ) => list,
        _ => return None,
    })
}
