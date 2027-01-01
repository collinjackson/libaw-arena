//! The unit types' numbers in docs/bot-abi.md are the ones a bot gets.
use libaw::data::UnitType;

#[test]
fn the_docs_unit_numbers_are_what_a_bot_gets() {
    let doc = include_str!("../../../docs/bot-abi.md").replace('\n', " ");
    let list = doc.split("`data/units.json`): ").nth(1).unwrap().split(". ").next().unwrap();
    let all: Vec<_> = list.split(", ").collect();
    for (i, item) in all.iter().enumerate() {
        let (n, name) = item.trim().split_once(' ').unwrap();
        let kind = UnitType::from_name(name).unwrap_or_else(|| panic!("no unit {name}"));
        // What answer() and legal_record() write.
        assert_eq!((n.parse(), kind as usize), (Ok(i), i), "{name}");
    }
    assert_eq!(all.len(), UnitType::COUNT);
}
