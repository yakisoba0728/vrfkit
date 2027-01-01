package vrfkit

import (
	"bytes"
	"compress/gzip"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"testing"
)

func TestVersion(t *testing.T) {
	if ABIVersion() != 1 {
		t.Fatal("unexpected ABI")
	}
	version, err := Version()
	if err != nil || version == "" {
		t.Fatalf("version: %v", err)
	}
}

func TestErrors(t *testing.T) {
	check := func(expected Status, err error) {
		t.Helper()
		var native *Error
		if !errors.As(err, &native) || native.Status != expected || native.Error() == "" {
			t.Fatalf("expected status %d, got %v", expected, err)
		}
	}
	_, err := InspectBytes(nil, true)
	check(StatusNullPointer, err)
	_, err = ValidateBytes([]byte{})
	check(StatusReplay, err)
	_, err = GameplayBytes([]byte{1, 2, 3})
	check(StatusReplay, err)
	_, err = VrfviewBytes([]byte{0}, 1001, false)
	check(StatusInvalidRate, err)
	_, err = InspectPath("\xff", false)
	check(StatusInvalidUTF8, err)
	_, err = ValidatePath("")
	check(StatusIO, err)
	_, err = VrfviewPath("", 1001, true)
	check(StatusInvalidRate, err)
	_, err = GameplayPath("test\x00suffix")
	if !errors.Is(err, ErrPathNUL) {
		t.Fatal("embedded NUL accepted")
	}
}

func TestProjectionParity(t *testing.T) {
	fixture, err := os.ReadFile("../../crates/vrfkit-ffi/tests/viewer.txt")
	if err != nil {
		t.Fatal(err)
	}
	data, err := hex.DecodeString(string(bytes.Join(bytes.Fields(fixture), nil)))
	if err != nil {
		t.Fatal(err)
	}
	// Exercise a space and both BMP and supplementary characters on Windows.
	path := filepath.Join(t.TempDir(), "test \uac00-\U0001F3AE")
	if err := os.WriteFile(path, data, 0600); err != nil {
		t.Fatal(err)
	}
	read := func(output []byte, err error) []byte {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
		if len(output) == 0 {
			t.Fatal("empty output")
		}
		return output
	}
	compare := func(file, memory []byte) {
		t.Helper()
		if !bytes.Equal(file, memory) {
			t.Fatal("different projections")
		}
	}
	for _, redact := range []bool{false, true} {
		doc := read(InspectBytes(data, redact))
		compare(read(InspectPath(path, redact)), doc)
		if !json.Valid(doc) || bytes.Contains(doc, []byte(`"friendly_name":null`)) != redact {
			t.Fatal("unexpected metadata redaction")
		}
	}
	compare(read(ValidatePath(path)), read(ValidateBytes(data)))
	compare(read(GameplayPath(path)), read(GameplayBytes(data)))
	plain := read(VrfviewBytes(data, 0, false))
	compare(read(VrfviewPath(path, 0, false)), plain)
	compressed := read(VrfviewBytes(data, 0, true))
	compare(read(VrfviewPath(path, 0, true)), compressed)
	reader, err := gzip.NewReader(bytes.NewReader(compressed))
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	compare(append(plain, '\n'), read(io.ReadAll(reader)))
}
