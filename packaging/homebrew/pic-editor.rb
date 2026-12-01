# Homebrew formula template for a personal tap (e.g. github.com/pic-editor/homebrew-tap).
# After publishing a release, replace VERSION and the SHA256 values with the
# ones from the release's .sha256 files, then commit this as Formula/pic-editor.rb
# in the tap repository. Users install with:
#   brew install pic-editor/tap/pic-editor
class PicEditor < Formula
  desc "Fast, non-modal terminal text editor"
  homepage "https://github.com/pic-editor/piceditor"
  version "VERSION"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/pic-editor/piceditor/releases/download/v#{version}/pe-v#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "SHA256_AARCH64_APPLE_DARWIN"
    end
    on_intel do
      url "https://github.com/pic-editor/piceditor/releases/download/v#{version}/pe-v#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "SHA256_X86_64_APPLE_DARWIN"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/pic-editor/piceditor/releases/download/v#{version}/pe-v#{version}-aarch64-unknown-linux-musl.tar.gz"
      sha256 "SHA256_AARCH64_LINUX_MUSL"
    end
    on_intel do
      url "https://github.com/pic-editor/piceditor/releases/download/v#{version}/pe-v#{version}-x86_64-unknown-linux-musl.tar.gz"
      sha256 "SHA256_X86_64_LINUX_MUSL"
    end
  end

  def install
    bin.install "pe"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/pe --version")
  end
end
