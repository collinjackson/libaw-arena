package transcript

import (
	"crypto/sha256"
	"encoding/hex"
	"testing"
)

func TestValidAction(t *testing.T) {
	ok := map[string]string{
		`{"type":"end_turn"}`: `{"type":"end_turn"}`,
		`{"type":"move","unit_id":5,"path":[[1,2],[1,3]],"then":{"type":"wait"}}`: `{"path":[[1,2],[1,3]],"then":{"type":"wait"},"type":"move","unit_id":5}`,
		// CONTRACT.md: instead of path a move may give only "to", its destination.
		`{"type":"move","unit_id":5,"to":[1,3],"then":{"type":"wait"}}`:                           `{"then":{"type":"wait"},"to":[1,3],"type":"move","unit_id":5}`,
		`{"type":"move","unit_id":5,"to":[1,3],"then":{"type":"attack","target":[2,3]}}`:          `{"then":{"target":[2,3],"type":"attack"},"to":[1,3],"type":"move","unit_id":5}`,
		`{"type":"move","unit_id":5,"to":[4,4],"then":{"type":"unload","cargo_id":7,"to":[4,5]}}`: `{"then":{"cargo_id":7,"to":[4,5],"type":"unload"},"to":[4,4],"type":"move","unit_id":5}`,
		`{"type":"move","unit_id":5,"to":[1,3],"then":{"type":"wait"},"why":"x"}`:                 `{"then":{"type":"wait"},"to":[1,3],"type":"move","unit_id":5}`,
	}
	for in, want := range ok {
		got, err := ValidAction([]byte(in))
		if err != nil || string(got) != want {
			t.Errorf("%s: got %s, %v; want %s", in, got, err, want)
		}
	}
	bad := []string{
		`{"type":"move","unit_id":5,"then":{"type":"wait"}}`,                           // neither
		`{"type":"move","unit_id":5,"path":[[1,3]],"to":[1,3],"then":{"type":"wait"}}`, // both
		`{"type":"move","unit_id":5,"to":[1],"then":{"type":"wait"}}`,                  // not [x, y]
		`{"type":"move","unit_id":5,"to":[1,300],"then":{"type":"wait"}}`,              // out of range
		`{"type":"move","unit_id":5,"to":"a","then":{"type":"wait"}}`,                  // not a point
		`{"type":"move","unit_id":5,"path":[],"then":{"type":"wait"}}`,                 // empty path
		`{"type":"move","unit_id":5,"to":[1,3],"then":{"type":"wait"},"extra":1}`,      // extra field
		`{"type":"build","at":[1,1],"unit":"Infantry","to":[1,1]}`,                     // to on a build
	}
	for _, in := range bad {
		if got, err := ValidAction([]byte(in)); err == nil {
			t.Errorf("%s: accepted as %s", in, got)
		}
	}
}

// crates/arena/tests/rerun.rs has the same numbers: the rerun is another program and must make the same link.
func TestTimedLink(t *testing.T) {
	head := ChainNextTimed(make([]byte, 32), 3, sha256.Sum256([]byte("obs")), []byte(`{"type":"end_turn"}`), 1234, 5)
	if got := hex.EncodeToString(head[:]); got != timedLink {
		t.Error(got)
	}
}

const timedLink = "0dfb0fe3d50dfd5629df69ea41c487e69d4336609c7eaed46032f57ce1fd448d"
