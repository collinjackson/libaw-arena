//! The VIEW answer decodes back to the same state, so a bot that brings libaw sees what the host
//! sees and picks from the same legal list.
#[test]
fn the_view_round_trips_through_postcard() {
    let v: serde_json::Value = serde_json::from_str(include_str!("../../../maps/skirmish.json")).unwrap();
    let s: libaw::State = if v.get("gameState").is_some() { libaw::awbw::state_from(&v) } else { serde_json::from_value(v).unwrap() };
    let b = arena_abi::answer(&s, &[], arena_abi::VIEW, 0);
    assert!(!b.is_empty());
    let back: libaw::State = postcard::from_bytes(&b).unwrap();
    assert_eq!(libaw::view::state_hash(&back), libaw::view::state_hash(&s));
    assert_eq!(libaw::actions::legal_actions(&back), libaw::actions::legal_actions(&s));
}

fn skirmish() -> libaw::State {
    let v: serde_json::Value = serde_json::from_str(include_str!("../../../maps/skirmish.json")).unwrap();
    if v.get("gameState").is_some() { libaw::awbw::state_from(&v) } else { serde_json::from_value(v).unwrap() }
}

/// GAME's last player byte is the team; PLAYERS gives team and CO. Allies share a number.
#[test]
fn game_and_players_carry_team_and_co() {
    let mut s = skirmish();
    assert!(s.players.len() >= 2);
    // Two sides in a 1v1: different numbers.
    let g = arena_abi::answer(&s, &[], arena_abi::GAME, 0);
    let n = u32::from_le_bytes(g[12..16].try_into().unwrap()) as usize;
    let teams: Vec<u8> = (0..n).map(|i| g[16 + i * arena_abi::PLAYER_SIZE + 15]).collect();
    assert_ne!(teams[0], teams[1]);

    // Make a 2v1: a third player on the first player's team.
    let mut third = s.players[0].clone();
    third.id = 999_999;
    third.order = 99;
    third.co = libaw::data::Co::from_name("Sami").unwrap();
    s.players.push(third);
    let g = arena_abi::answer(&s, &[], arena_abi::GAME, 0);
    let team = |i: usize| g[16 + i * arena_abi::PLAYER_SIZE + 15];
    assert_eq!(team(0), team(2));
    assert_ne!(team(0), team(1));

    let p = arena_abi::answer(&s, &[], arena_abi::PLAYERS, 0);
    assert_eq!(u32::from_le_bytes(p[0..4].try_into().unwrap()) as usize, s.players.len());
    for (i, pl) in s.players.iter().enumerate() {
        let r = &p[4 + i * arena_abi::PLAYER_INFO_SIZE..][..arena_abi::PLAYER_INFO_SIZE];
        assert_eq!(u32::from_le_bytes(r[0..4].try_into().unwrap()), pl.id);
        assert_eq!(r[4], team(i));
        assert_eq!(r[5], pl.co as u8);
        assert_eq!(libaw::data::Co::from_index(r[5]), Some(pl.co));
    }
    assert_eq!(p[4 + 2 * arena_abi::PLAYER_INFO_SIZE + 5], libaw::data::Co::from_name("Sami").unwrap() as u8);
}
