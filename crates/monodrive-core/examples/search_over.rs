//! What the Rust search language makes of each search in a file, one JSON
//! object a line, which the Blood desktop's tests compare with what Blood's
//! makes of it (`app/search_parity_tests.blood`).
//!
//! `search_over <searches>`

use monodrive_core::search::{
    Filter, Looks, Query, Scope, Search, Term, complete, lift, split, start_filter,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Typed {
    text: String,
    contents: bool,
}

fn said<T>(done: Result<T, String>, show: impl FnOnce(T) -> Value) -> Value {
    done.map_or_else(|why| json!({ "refused": why }), show)
}

/// What the field makes of `text` with the caret at `caret`.
fn typing(text: &str, caret: usize) -> Value {
    let lifted = lift(&Query::default(), text, caret);
    let list = complete(&Query::default(), text, caret);
    let items = list.items.iter().map(|item| json!([item.text, item.label]));
    json!({
        "lifted": lifted.map(|l| json!([l.filters.to_string(), l.text, l.caret])),
        "completions": items.collect::<Vec<_>>(),
        "accepted": list.accept(text, 0),
    })
}

fn answer(typed: &Typed) -> Value {
    let search = Search {
        text: typed.text.clone(),
        looks: match typed.contents {
            true => Looks::Contents,
            false => Looks::Names,
        },
        scope: Scope::Everywhere,
    };
    let (filters, words) = split(&typed.text);
    let text = &typed.text;
    let carets = (0..=text.len()).filter(|at| text.is_char_boundary(*at));
    json!({
        "kept": said(search.stored(), Value::from),
        "labels": said(Query::parse(text), |q| {
            q.terms.iter().map(Term::label).collect::<Vec<_>>().into()
        }),
        "split": [filters.to_string(), words],
        "started": Filter::ALL.map(|filter| start_filter(text, filter)),
        "typing": carets.map(|at| typing(text, at)).collect::<Vec<_>>(),
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [searches] = args.as_slice() else {
        return Err("usage: search_over <searches>".into());
    };
    for line in std::fs::read_to_string(searches)?.lines() {
        println!("{}", answer(&serde_json::from_str(line)?));
    }
    Ok(())
}
