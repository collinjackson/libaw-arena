// Package transcript is the evidence format shared by the loader (which signs it) and verify
// (which checks it): the bundle commitment, the seat nonce, the hash chain over decisions, and the
// strict reply schema. Standard library only.
package transcript

import (
	"bytes"
	"crypto/ed25519"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
)

const (
	// Version is what this loader signs: every decision has the bot's time, and there is a Summary. V1, from loaders before it, has neither.
	Version = "awbw-cs-transcript-v2"
	V1      = "awbw-cs-transcript-v1"
	// SeatAudience is the custom attestation token's audience. Not https://sts.googleapis.com, so
	// the seat token can't be exchanged at any owner's provider.
	SeatAudience = "https://awbw-ladder.invalid/cs-seat-v1"
)

// Commitment is the bundle's salted commitment, what the owner publishes for a rating entry:
// SHA-256("awbw-cs-commit-v1" || salt || SHA-256(bot) || SHA-256(env)). The salt (32 random
// bytes, sealed inside the bundle) keeps a guess at the bot from being confirmed against it.
func Commitment(salt, bin, env []byte) [32]byte {
	hb, he := sha256.Sum256(bin), sha256.Sum256(env)
	h := sha256.New()
	h.Write([]byte("awbw-cs-commit-v1"))
	h.Write(salt)
	h.Write(hb[:])
	h.Write(he[:])
	var c [32]byte
	copy(c[:], h.Sum(nil))
	return c
}

// SeatNonce binds the seat key to the bundle, the game and the seat: hex SHA-256 of
// "awbw-cs-seat-v1\n" + hex(pub) + "\n" + hex(commitment) + "\n" + game + "\n" + seat.
// 64 characters (the launcher takes nonces of 10 to 74 bytes).
func SeatNonce(pub ed25519.PublicKey, commit []byte, game, seat string) string {
	s := sha256.Sum256([]byte("awbw-cs-seat-v1\n" + hex.EncodeToString(pub) + "\n" + hex.EncodeToString(commit) + "\n" + game + "\n" + seat))
	return hex.EncodeToString(s[:])
}

// ChainNext: SHA-256("awbw-cs-tx-v1" || prev || i as 8 bytes big-endian || SHA-256(observation)
// || SHA-256(action)). The chain starts from 32 zero bytes; each head is signed by the seat key.
func ChainNext(prev []byte, i int, obs [32]byte, action []byte) [32]byte {
	ha := sha256.Sum256(action)
	var ib [8]byte
	binary.BigEndian.PutUint64(ib[:], uint64(i))
	h := sha256.New()
	h.Write([]byte("awbw-cs-tx-v1"))
	h.Write(prev)
	h.Write(ib[:])
	h.Write(obs[:])
	h.Write(ha[:])
	var c [32]byte
	copy(c[:], h.Sum(nil))
	return c
}

// ChainNextTimed is version 2's link: SHA-256("awbw-cs-tx-v2" || prev || i || SHA-256(observation) || SHA-256(action)
// || ms || api_ms), the numbers as 8 bytes big-endian.
func ChainNextTimed(prev []byte, i int, obs [32]byte, action []byte, ms, apiMS int64) [32]byte {
	ha := sha256.Sum256(action)
	h := sha256.New()
	h.Write([]byte("awbw-cs-tx-v2"))
	h.Write(prev)
	binary.Write(h, binary.BigEndian, uint64(i))
	h.Write(obs[:])
	h.Write(ha[:])
	binary.Write(h, binary.BigEndian, uint64(ms))
	binary.Write(h, binary.BigEndian, uint64(apiMS))
	var c [32]byte
	copy(c[:], h.Sum(nil))
	return c
}

// Next is entry e's link in a transcript of the given version. It fails if the entry doesn't fit the version: a
// version 1 entry with a time would show a number that nothing signs.
func Next(version string, prev []byte, i int, obs [32]byte, e Entry) ([32]byte, error) {
	switch {
	case version == V1 && e.MS == nil && e.APIMS == nil:
		return ChainNext(prev, i, obs, []byte(e.Action)), nil
	case version == Version && e.MS != nil && e.APIMS != nil && *e.MS >= 0 && *e.APIMS >= 0:
		return ChainNextTimed(prev, i, obs, []byte(e.Action), *e.MS, *e.APIMS), nil
	}
	return [32]byte{}, errors.New("the times don't fit the version")
}

// FinalMessage is what FinalSig signs: "awbw-cs-final-v1" || nonce || head || count (8 bytes) || end.
// It fixes the number of decisions, so a transcript can't be cut short and passed off as whole.
func FinalMessage(nonce string, head []byte, n int, end string) []byte {
	var nb [8]byte
	binary.BigEndian.PutUint64(nb[:], uint64(n))
	m := append([]byte("awbw-cs-final-v1"), nonce...)
	m = append(m, head...)
	m = append(m, nb[:]...)
	return append(m, end...)
}

// Final is what FinalSig signs in a transcript of tx's version, with the chain's head: FinalMessage in version 1. In version 2,
// "awbw-cs-final-v2" || nonce || head || count (8 bytes) || SHA-256(summary), so everything in the summary is signed as it is
// written. It fails if a field outside the summary says something else. extra: what the summary has and this program doesn't
// know, from a later loader. That is signed too, and no reason to fail.
func Final(tx *Transcript, head []byte) (msg []byte, sum Summary, extra []string, err error) {
	n := len(tx.Entries)
	if tx.Version == V1 {
		if tx.Summary != "" {
			return nil, sum, nil, errors.New("version 1 signs no summary")
		}
		return FinalMessage(tx.Nonce, head, n, tx.End), Summary{End: tx.End}, nil, nil
	}
	var all map[string]json.RawMessage
	if err := json.Unmarshal([]byte(tx.Summary), &all); err != nil {
		return nil, sum, nil, fmt.Errorf("the summary: %w", err)
	}
	if err := json.Unmarshal([]byte(tx.Summary), &sum); err != nil {
		return nil, sum, nil, fmt.Errorf("the summary: %w", err)
	}
	if sum.End != tx.End || sum.CiphertextSHA256 != tx.CiphertextSHA256 || sum.Sandbox != tx.Sandbox || sum.CPU != tx.CPU || sum.Cores != tx.Cores {
		return nil, sum, nil, errors.New("the summary and the transcript's own fields differ")
	}
	if (sum.End == "bot" || sum.End == "cap") != (sum.Unanswered != nil) {
		return nil, sum, nil, errors.New("a position without an answer goes with the ends bot and cap, and no others")
	}
	if u := sum.Unanswered; u != nil {
		if b, err := hex.DecodeString(u.Obs); err != nil || len(b) != 32 || u.MS < 0 || u.APIMS < 0 {
			return nil, sum, nil, errors.New("the position without an answer isn't in the form the loader writes")
		}
	}
	for k := range all {
		if !slices.Contains([]string{"end", "unanswered", "terms", "ciphertext_sha256", "sandbox", "cpu", "cores"}, k) {
			extra = append(extra, k)
		}
	}
	slices.Sort(extra)
	h := sha256.Sum256([]byte(tx.Summary))
	msg = append([]byte("awbw-cs-final-v2"), tx.Nonce...)
	msg = append(msg, head...)
	msg = binary.BigEndian.AppendUint64(msg, uint64(n))
	return append(msg, h[:]...), sum, extra, nil
}

// Summary is what version 2 signs at the end, beside the entries.
type Summary struct {
	End              string          `json:"end"`
	Unanswered       *Unanswered     `json:"unanswered,omitempty"`
	Terms            json.RawMessage `json:"terms,omitempty"` // what the referee said of the game before the first decision (POST /terms)
	CiphertextSHA256 string          `json:"ciphertext_sha256"`
	Sandbox          string          `json:"sandbox"`
	CPU              string          `json:"cpu"`
	Cores            int             `json:"cores"`
}

// Unanswered is the position that ended the game: the bot was asked and gave no answer, or was over the cap (then it
// wasn't shown it). Without its hash a referee could end a game with a position that isn't the game's.
type Unanswered struct {
	Obs   string `json:"obs_sha256"`
	Why   string `json:"why"` // exited, unread (its input), silent or cap
	MS    int64  `json:"ms"`  // from asking to giving up, as in an entry
	APIMS int64  `json:"api_ms"`
}

// Transcript is what the loader signs and hands the referee at the end of the game.
type Transcript struct {
	Version          string  `json:"version"`
	Game             string  `json:"game"`
	Seat             string  `json:"seat"`
	PublicKey        string  `json:"public_key"`
	Commitment       string  `json:"commitment"`
	CiphertextSHA256 string  `json:"ciphertext_sha256"`
	Nonce            string  `json:"nonce"`
	SeatToken        string  `json:"seat_token"` // the custom attestation token (eat_nonce = [Nonce])
	Sandbox          string  `json:"sandbox"`
	CPU              string  `json:"cpu"`
	Cores            int     `json:"cores"`
	Entries          []Entry `json:"entries"`
	Chain            string  `json:"chain"`             // the head after the last entry
	End              string  `json:"end"`               // why this seat's game ended: finish, cap, idle, bot
	Summary          string  `json:"summary,omitempty"` // version 2: a Summary as JSON text, signed as it is written
	FinalSig         string  `json:"final_sig"`         // over Final
}

// Entry is one decision: the observation's hash, the action exactly as sent, the bot's time and the bot API's
// (version 2; CONTRACT.md, "The clock"), and the chain head after.
type Entry struct {
	I      int    `json:"i"`
	Obs    string `json:"obs_sha256"`
	Action string `json:"action"`
	MS     *int64 `json:"ms,omitempty"`     // the bot's own time, in whole milliseconds
	APIMS  *int64 `json:"api_ms,omitempty"` // the time the sandbox's bot API worked for it, not in MS
	Chain  string `json:"chain"`
	Sig    string `json:"sig"`
}

var thenTypes = map[string]bool{"wait": true, "attack": true, "attack_seam": true, "capture": true, "load": true,
	"join": true, "supply": true, "hide": true, "unhide": true, "delete": true, "launch": true, "repair": true, "unload": true}

// ValidAction checks a bot reply against the contract action schema (libaw awbw::action_to_contract)
// with bounds, and re-encodes it canonically (sorted keys, only the schema's fields). Anything
// else, extra fields included, is refused: a reply carries a move and nothing more. "error" (a
// bot's own failure note) is kept up to 1024 bytes.
func ValidAction(raw []byte) ([]byte, error) {
	d := json.NewDecoder(bytes.NewReader(raw))
	d.UseNumber()
	var v map[string]any
	if err := d.Decode(&v); err != nil {
		return nil, err
	}
	out := map[string]any{}
	str := func(m map[string]any, k string, max int) (string, error) {
		s, ok := m[k].(string)
		if !ok || len(s) == 0 || len(s) > max {
			return "", fmt.Errorf("%s: want a string of 1..%d bytes", k, max)
		}
		return s, nil
	}
	num := func(m map[string]any, k string, max int64) (int64, error) {
		n, ok := m[k].(json.Number)
		if !ok {
			return 0, fmt.Errorf("%s: want an integer", k)
		}
		i, err := n.Int64()
		if err != nil || i < 0 || i > max {
			return 0, fmt.Errorf("%s: want an integer in 0..%d", k, max)
		}
		return i, nil
	}
	xy := func(x any) ([]int64, error) {
		a, ok := x.([]any)
		if !ok || len(a) != 2 {
			return nil, errors.New("want [x, y]")
		}
		var p []int64
		for _, c := range a {
			i, err := num(map[string]any{"c": c}, "c", 255)
			if err != nil {
				return nil, errors.New("want [x, y] in 0..255")
			}
			p = append(p, i)
		}
		return p, nil
	}
	if e, ok := v["error"]; ok {
		s, ok := e.(string)
		if !ok || len(s) > 1024 {
			return nil, errors.New("error: want a string of at most 1024 bytes")
		}
		out["error"] = s
	}
	t, err := str(v, "type", 16)
	if err != nil {
		return nil, err
	}
	out["type"] = t
	allowed := map[string]bool{"type": true, "error": true}
	switch t {
	case "end_turn":
	case "power":
		p, err := str(v, "power", 16)
		if err != nil {
			return nil, err
		}
		out["power"] = p
		allowed["power"] = true
	case "build":
		at, err := xy(v["at"])
		if err != nil {
			return nil, fmt.Errorf("at: %v", err)
		}
		u, err := str(v, "unit", 32)
		if err != nil {
			return nil, err
		}
		out["at"], out["unit"] = at, u
		allowed["at"], allowed["unit"] = true, true
	case "move":
		id, err := num(v, "unit_id", 1<<40)
		if err != nil {
			return nil, err
		}
		// A move gives either "path" (the unit's tile to where it stops) or only "to" (its
		// destination; the referee picks the cheapest path), never both.
		_, hasPath := v["path"]
		_, hasTo := v["to"]
		if hasPath == hasTo {
			return nil, errors.New("move: want exactly one of path and to")
		}
		if hasTo {
			q, err := xy(v["to"])
			if err != nil {
				return nil, fmt.Errorf("to: %v", err)
			}
			out["to"] = q
			allowed["to"] = true
		} else {
			pa, ok := v["path"].([]any)
			if !ok || len(pa) == 0 || len(pa) > 64 {
				return nil, errors.New("path: want 1..64 points")
			}
			var path [][]int64
			for _, p := range pa {
				q, err := xy(p)
				if err != nil {
					return nil, fmt.Errorf("path: %v", err)
				}
				path = append(path, q)
			}
			out["path"] = path
			allowed["path"] = true
		}
		th, ok := v["then"].(map[string]any)
		if !ok {
			return nil, errors.New("then: want an object")
		}
		tt, err := str(th, "type", 16)
		if err != nil || !thenTypes[tt] {
			return nil, errors.New("then.type: unknown")
		}
		then := map[string]any{"type": tt}
		for k, x := range th {
			switch k {
			case "type":
			case "target", "to":
				q, err := xy(x)
				if err != nil {
					return nil, fmt.Errorf("then.%s: %v", k, err)
				}
				then[k] = q
			case "cargo_id":
				c, err := num(th, k, 1<<40)
				if err != nil {
					return nil, err
				}
				then[k] = c
			default:
				return nil, fmt.Errorf("then.%s: not in the schema", k)
			}
		}
		out["unit_id"], out["then"] = id, then
		allowed["unit_id"], allowed["then"] = true, true
	default:
		return nil, fmt.Errorf("type %q: not in the schema", t)
	}
	for k := range v {
		// The bot's own extras ("why", "plan") are dropped, as before; anything else is refused.
		if !allowed[k] && k != "why" && k != "plan" {
			return nil, fmt.Errorf("%s: not in the schema", k)
		}
	}
	return json.Marshal(out)
}
