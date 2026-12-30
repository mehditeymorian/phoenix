# Written by tools/cask at every release.
cask "phoenix-ide" do
  version "0.12.0"
  sha256 "5526d62a36373eef73db360c94c92a98435403f9a3caa83ad349929cf89e01c6"

  url "https://github.com/mehditeymorian/phoenix/releases/download/v#{version}/Phoenix-#{version}-macos-arm64.zip"
  name "Phoenix"
  desc "Look into your projects while agents write the code"
  homepage "https://github.com/mehditeymorian/phoenix"

  livecheck do
    url :url
    strategy :github_latest
  end

  auto_updates true
  conflicts_with cask: "phoenix"
  depends_on arch: :arm64
  depends_on macos: :ventura

  app "Phoenix.app"
  binary "#{appdir}/Phoenix.app/Contents/MacOS/phoenix"

  # Not notarised by Apple yet, so macOS would refuse to open it with the mark Homebrew puts on downloads.
  # Homebrew has compared the download with the checksum above by now.
  preflight_steps do
    run "/usr/bin/xattr", args: ["-dr", "com.apple.quarantine", "{{staged_path}}/Phoenix.app"]
  end

  zap trash: [
    "~/.config/phoenix-ide",
    "~/Library/Application Support/phoenix-ide",
    "~/Library/Caches/phoenix-ide",
  ]

  caveats <<~EOS
    Phoenix is not notarised by Apple yet. This cask takes the quarantine mark off it, so macOS opens it without asking.
  EOS
end
