# Template only. Replace all four zero digests from the verified release.
class Vrfkit < Formula
  desc "Decode VALORANT replay files and export gameplay data"
  homepage "https://github.com/yakisoba0728/vrfkit"
  version "0.10.0"
  license "Apache-2.0"

  base = "https://github.com/yakisoba0728/vrfkit/releases/download/v#{version}"

  on_macos do
    on_arm do
      url "#{base}/vrfkit-v#{version}-macos-arm64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end

    on_intel do
      url "#{base}/vrfkit-v#{version}-macos-x64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  on_linux do
    on_arm do
      url "#{base}/vrfkit-v#{version}-linux-arm64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end

    on_intel do
      url "#{base}/vrfkit-v#{version}-linux-x64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  def install
    bin.install "vrfkit"
    doc.install "LICENSE", "NOTICE.md", "README.md"
  end

  test do
    assert_equal "vrfkit #{version}", shell_output("#{bin}/vrfkit --version").strip
  end
end
