package main

import (
	"bytes"
	"crypto/rand"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"time"
)

type object = map[string]any

var x uint32 = 2463534242

func number(n int) int {
	x ^= x << 13
	x ^= x >> 17
	x ^= x << 5
	return int(x % uint32(n))
}

func call(method, path string, body object) object {
	var b []byte
	if body != nil {
		b, _ = json.Marshal(body)
	}
	q, _ := http.NewRequest(method, os.Getenv("BATTLE_LAB_BOT_URL")+path, bytes.NewReader(b))
	q.Header.Set("Authorization", "Bearer "+os.Getenv("BATTLE_LAB_BOT_KEY"))
	q.Header.Set("Content-Type", "application/json")
	r, err := http.DefaultClient.Do(q)
	if err != nil {
		panic(err)
	}
	defer r.Body.Close()
	b, _ = io.ReadAll(r.Body)
	if r.StatusCode != 200 {
		panic(fmt.Sprint(path, ": ", r.StatusCode, " ", string(b)))
	}
	var o object
	json.Unmarshal(b, &o)
	return o
}

func options(game string, o object, query string, args object) []any {
	args["cursor"] = 0
	return call("POST", game+"/options", object{"expectedVersion": o["version"], "query": query, "args": args})["options"].([]any)
}

func turn(game string) {
	o := call("GET", game+"/observation", nil)
	me, lease, asked := o["playerId"], call("POST", game+"/lease", object{"workerId": "w"}), map[any]bool{}
	for o["battlefield"].(object)["currentPlayerId"] == me {
		var pick object
		for _, e := range o["battlefield"].(object)["units"].([]any) {
			u := e.(object)
			if u["ownerId"] != me || u["hasActed"].(bool) || asked[u["id"]] {
				continue
			}
			asked[u["id"]] = true
			if l := options(game, o, "UNIT", object{"unitId": u["id"]}); len(l) > 0 {
				pick = l[number(len(l))].(object)
				break
			}
		}
		if pick == nil && number(4) != 0 {
			if l := options(game, o, "PRODUCTION", object{}); len(l) > 0 {
				pick = l[number(len(l))].(object)
			}
		}
		a := object{"submissionId": rand.Text(), "expectedVersion": o["version"], "workerId": "w", "generation": lease["generation"]}
		if pick != nil {
			a["optionId"] = pick["optionId"]
		} else {
			a["operation"] = "END_TURN"
		}
		o = call("POST", game+"/actions", a)["observation"].(object)
		if pick == nil {
			return
		}
	}
}

func main() {
	for {
		for _, e := range call("GET", "/games", nil)["games"].([]any) {
			if g := e.(object); g["phase"] == "PLAYING" && g["currentPlayerId"] == g["playerId"] {
				turn("/games/" + g["gameId"].(string))
			}
		}
		time.Sleep(20 * time.Millisecond)
	}
}
