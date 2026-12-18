//! Names: how the text's spelling maps to the registry's, and the "did you mean" hints.

/// `from_min` labelled `From Min`: the default label of an enum variant or a group.
pub(crate) fn title(name: &str) -> String {
    name.split('_')
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A variant's text name: its label in snake case, so `Y Up` is `y_up` and
/// `Contain (Fit)` is `contain_fit`. The printer writes the same names.
pub(crate) fn variant(label: &str) -> String {
    label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("_")
}

/// The registry's kebab-case id of a snake-case name: `sample_texture` is `sample-texture`.
pub(crate) fn kebab(snake: &str) -> String {
    snake.replace('_', "-")
}

/// Whether a call written as `call`, in kebab case, names the group `id`: a library
/// group is called with or without its `std-`.
pub(crate) fn calls(call: &str, id: &str) -> bool {
    call == id || id.strip_prefix("std-") == Some(call)
}

pub(crate) fn snake(kebab: &str) -> String {
    kebab.replace('-', "_")
}

/// Case and underscores don't count toward a near miss: `sampleTexture` is `sample_texture`.
fn folded(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            let cost = usize::from(ca != *cb);
            row[j + 1] = (diagonal + cost).min(row[j + 1] + 1).min(row[j] + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

/// The choices a name is probably meant to be: the same name in another case
/// or with other underscores first, then the closest by edit distance.
pub(crate) fn suggest<'c>(given: &str, choices: impl IntoIterator<Item = &'c str>) -> Vec<String> {
    let folded_given = folded(given);
    let mut same = Vec::new();
    let mut near: Vec<(usize, String)> = Vec::new();
    for choice in choices {
        if choice == given {
            continue;
        }
        let folded_choice = folded(choice);
        if folded_choice == folded_given {
            same.push(choice.to_owned());
            continue;
        }
        let d = distance(&folded_given, &folded_choice);
        if d <= (folded_given.chars().count() / 3).max(1) {
            near.push((d, choice.to_owned()));
        }
    }
    near.sort();
    let mut found = same;
    found.extend(near.into_iter().map(|(_, c)| c).take(3));
    found
}

/// What follows the error's `;`: the near misses, and every choice when there are eight or fewer.
pub(crate) fn hint(given: &str, choices: &[String], label: &str) -> String {
    let near = suggest(given, choices.iter().map(String::as_str));
    let mut parts = Vec::new();
    if let Some((first, rest)) = near.split_first() {
        let mut part = format!("did you mean {first}?");
        if !rest.is_empty() {
            part.push_str(&format!(" (or {})", rest.join(", ")));
        }
        parts.push(part);
    }
    if !choices.is_empty() && choices.len() <= 8 {
        parts.push(format!("{label}: {}", choices.join(", ")));
    }
    parts.join("; ")
}
