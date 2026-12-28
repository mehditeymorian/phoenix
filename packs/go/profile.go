// Runs a Go program with a CPU and memory profiler added, without changing its source.
//
//	go run profile.go OUT PACKAGE [arguments]
//
// The build overlay gives the compiler a main that starts the profiler and calls yours. Your files stay as
// they are, and line numbers stay right. A piece is written every second, so a program that is stopped or
// calls os.Exit still leaves almost everything it did.
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"regexp"
	"syscall"
)

const added = `package main

import (
	phoenixfmt "fmt"
	phoenixos "os"
	phoenixpprof "runtime/pprof"
	phoenixsync "sync"
	phoenixtime "time"
)

func main() {
	out := phoenixos.Getenv("PHOENIX_PROFILE")
	var lock phoenixsync.Mutex
	piece, file := 0, (*phoenixos.File)(nil)
	begin := func() {
		piece++
		file, _ = phoenixos.Create(phoenixfmt.Sprintf("%s/cpu-%04d.pb.gz", out, piece))
		phoenixpprof.StartCPUProfile(file)
	}
	end := func() {
		phoenixpprof.StopCPUProfile()
		file.Close()
	}
	memory := func() {
		if f, err := phoenixos.Create(out + "/mem.tmp"); err == nil {
			phoenixpprof.Lookup("allocs").WriteTo(f, 0)
			f.Close()
			phoenixos.Rename(out+"/mem.tmp", out+"/mem.pb.gz")
		}
	}
	begin()
	go func() {
		for {
			phoenixtime.Sleep(phoenixtime.Second)
			lock.Lock()
			end()
			memory()
			begin()
			lock.Unlock()
		}
	}()
	defer func() {
		lock.Lock()
		end()
		memory()
	}()
	phoenixmain()
}
`

func fail(text string, err error) {
	fmt.Fprintln(os.Stderr, text, err)
	os.Exit(1)
}

func main() {
	out, target := os.Args[1], os.Args[2]
	list, err := exec.Command("go", "list", "-json=Dir,GoFiles,CgoFiles", target).Output()
	if err != nil {
		fail("go list:", err)
	}
	var pack struct {
		Dir               string
		GoFiles, CgoFiles []string
	}
	if err := json.Unmarshal(list, &pack); err != nil {
		fail("go list:", err)
	}
	replace := map[string]string{}
	entry := regexp.MustCompile(`(?m)^func main\(\)`)
	for _, name := range append(pack.GoFiles, pack.CgoFiles...) {
		path := filepath.Join(pack.Dir, name)
		text, err := os.ReadFile(path)
		if err == nil && entry.Match(text) {
			changed := filepath.Join(out, "main.txt")
			os.WriteFile(changed, entry.ReplaceAll(text, []byte("func phoenixmain()")), 0o644)
			replace[path] = changed
		}
	}
	if len(replace) == 0 {
		fail("there is no func main() in", fmt.Errorf("%s", target))
	}
	helper := filepath.Join(out, "added.txt")
	os.WriteFile(helper, []byte(added), 0o644)
	replace[filepath.Join(pack.Dir, "phoenix_profile_main.go")] = helper
	overlay, _ := json.Marshal(map[string]any{"Replace": replace})
	plan := filepath.Join(out, "overlay.json")
	os.WriteFile(plan, overlay, 0o644)
	binary := filepath.Join(out, "program")
	build := exec.Command("go", "build", "-overlay", plan, "-o", binary, target)
	build.Stdout, build.Stderr = os.Stdout, os.Stderr
	if build.Run() != nil {
		os.Exit(1)
	}
	run := exec.Command(binary, os.Args[3:]...)
	run.Stdin, run.Stdout, run.Stderr = os.Stdin, os.Stdout, os.Stderr
	run.Env = append(os.Environ(), "PHOENIX_PROFILE="+out)
	// Interrupts reach the program directly; this only has to outlive it.
	signal.Ignore(os.Interrupt, syscall.SIGTERM)
	err = run.Run()
	os.Remove(binary)
	if exit, ok := err.(*exec.ExitError); ok {
		os.Exit(max(exit.ExitCode(), 1))
	}
}
