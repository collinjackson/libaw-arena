// Command seal is the owner's side: it packs a bot into a bundle and seals it with
// envelope encryption, so only an attested loader can open it.
//
//	seal -key projects/P/locations/L/keyRings/R/cryptoKeys/K -bot PATH [-env FILE] -out PREFIX
//
// It writes PREFIX.enc (12-byte nonce, then AES-256-GCM, AAD "awbw-cs-bundle-v1", of a tar.gz
// holding `bot`, `env` and `salt`, 32 random bytes) and PREFIX.dek (the fresh 256-bit data key,
// encrypted by Cloud KMS). It prints the bundle's salted commitment (what the owner publishes for a
// rating entry; the loader's seat token and transcript carry it) and the ciphertext's SHA-256 (the
// copy the operator keeps and serves). It writes the salt to PREFIX.salt for the owner to keep:
// with it the owner can later open the commitment to a judge.
// The plaintext data key never touches the disk. Auth: an access token in $TOKEN
// (gcloud auth print-access-token), with cloudkms.cryptoKeyVersions.useToEncrypt on the key.
package main

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"crypto/aes"
	"crypto/cipher"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"log"
	"net/http"
	"os"

	"github.com/collinjackson/libaw-arena/sealed/transcript"
)

func main() {
	key := flag.String("key", "", "Cloud KMS key resource name")
	bot := flag.String("bot", "", "bot executable (Linux x86_64; runs as `bot stdio`)")
	envf := flag.String("env", "", "optional env file (KEY=VALUE lines): the bot's whole environment")
	out := flag.String("out", "", "output prefix")
	flag.Parse()
	if *key == "" || *bot == "" || *out == "" || os.Getenv("TOKEN") == "" {
		flag.Usage()
		os.Exit(2)
	}
	var tgz bytes.Buffer
	zw := gzip.NewWriter(&tgz)
	tw := tar.NewWriter(zw)
	add := func(name, path string, mode int64) {
		b, err := os.ReadFile(path)
		if err != nil {
			log.Fatal(err)
		}
		if err := tw.WriteHeader(&tar.Header{Name: name, Mode: mode, Size: int64(len(b))}); err != nil {
			log.Fatal(err)
		}
		tw.Write(b)
	}
	salt := make([]byte, 32)
	rand.Read(salt)
	addBytes := func(name string, b []byte, mode int64) {
		if err := tw.WriteHeader(&tar.Header{Name: name, Mode: mode, Size: int64(len(b))}); err != nil {
			log.Fatal(err)
		}
		tw.Write(b)
	}
	add("bot", *bot, 0o755)
	var envb []byte
	if *envf != "" {
		add("env", *envf, 0o644)
		envb, _ = os.ReadFile(*envf)
	}
	addBytes("salt", salt, 0o600)
	binb, _ := os.ReadFile(*bot)
	tw.Close()
	zw.Close()
	plain := tgz.Bytes()

	dek := make([]byte, 32)
	nonce := make([]byte, 12)
	rand.Read(dek)
	rand.Read(nonce)
	blk, _ := aes.NewCipher(dek)
	g, _ := cipher.NewGCM(blk)
	if len(plain) > 1<<30-1<<10 {
		log.Fatalf("the bundle is %d MB, and the loader reads at most 1024", len(plain)>>20)
	}
	sealed := append(nonce, g.Seal(nil, nonce, plain, []byte("awbw-cs-bundle-v1"))...)

	body, _ := json.Marshal(map[string]string{"plaintext": base64.StdEncoding.EncodeToString(dek)})
	req, _ := http.NewRequest("POST", "https://cloudkms.googleapis.com/v1/"+*key+":encrypt", bytes.NewReader(body))
	req.Header.Set("Authorization", "Bearer "+os.Getenv("TOKEN"))
	req.Header.Set("Content-Type", "application/json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		log.Fatal(err)
	}
	rb, _ := io.ReadAll(resp.Body)
	if resp.StatusCode != 200 {
		log.Fatalf("KMS encrypt: HTTP %d: %s", resp.StatusCode, rb)
	}
	var r struct{ Ciphertext string }
	json.Unmarshal(rb, &r)
	wrapped, _ := base64.StdEncoding.DecodeString(r.Ciphertext)
	clear(dek)
	// The salt first, and never over another: a lost one can't be made again.
	f, err := os.OpenFile(*out+".salt", os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err == nil {
		_, err = f.Write(salt)
	}
	if err == nil {
		err = f.Close()
	}
	if err != nil {
		log.Fatal(err)
	}
	if err := os.WriteFile(*out+".enc", sealed, 0o600); err != nil {
		log.Fatal(err)
	}
	if err := os.WriteFile(*out+".dek", wrapped, 0o600); err != nil {
		log.Fatal(err)
	}
	c := transcript.Commitment(salt, binb, envb)
	encSum := sha256.Sum256(sealed)
	fmt.Printf("sealed %d bytes\ncommitment %x\nciphertext_sha256 %x\n", len(plain), c, encSum)
}
