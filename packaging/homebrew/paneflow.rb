cask "paneflow" do
  version "0.0.0"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"

  url "https://github.com/arthjean/paneflow/releases/download/v#{version}/paneflow-#{version}-aarch64-apple-darwin.dmg",
      verified: "github.com/arthjean/paneflow/"

  name "PaneFlow"
  desc "Native terminal workspace for parallel coding agents"
  homepage "https://paneflow.dev"

  depends_on macos: ">= :ventura"
  depends_on arch: :arm64

  app "PaneFlow.app"

  zap trash: [
    "~/.paneflow",
    "~/Library/Application Support/paneflow",
    "~/Library/Caches/paneflow",
  ]
end
