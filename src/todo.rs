//! The to-do list and the file it is kept in, one `[ ] task` or `[x] task` a
//! line. No Windows calls.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub done: bool,
    pub text: String,
}

pub fn parse(file: &str) -> Vec<Item> {
    file.trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (done, text) = match line.get(..3) {
                Some("[x]" | "[X]") => (true, &line[3..]),
                Some("[ ]") => (false, &line[3..]),
                // A line typed into the file by hand is still a task.
                _ => (false, line),
            };
            let text = text.trim().to_string();
            (!text.is_empty()).then_some(Item { done, text })
        })
        .collect()
}

pub fn write(items: &[Item]) -> String {
    items
        .iter()
        .map(|item| format!("[{}] {}\n", if item.done { 'x' } else { ' ' }, item.text))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_reads_back_as_written() {
        let items = vec![
            Item { done: false, text: "water the plants".into() },
            Item { done: true, text: "[x] is part of this one".into() },
        ];
        assert_eq!(parse(&write(&items)), items);
    }

    #[test]
    fn lines_written_by_hand_are_tasks() {
        let items = parse("\u{feff}milk\r\n\r\n[X]  eggs\n[ ]\né\n");
        let texts: Vec<_> = items.iter().map(|i| (i.done, i.text.as_str())).collect();
        assert_eq!(texts, [(false, "milk"), (true, "eggs"), (false, "é")]);
    }
}
