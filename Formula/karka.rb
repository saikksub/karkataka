# Homebrew formula: builds karka from source (macOS).
#
#   brew tap saikksub/karkataka https://github.com/saikksub/karkataka
#   brew install --HEAD karka        # from main, until a release has url/sha256 below
#
# Releases (maintainers): tag vX.Y.Z, then add `url ".../archive/refs/tags/vX.Y.Z.tar.gz"` and its
# `sha256` (shasum -a 256 of that tarball) above `head`, so `brew install karka` works.
class Karka < Formula
  desc "Video editing from the command line, for people and AI agents"
  homepage "https://github.com/saikksub/karkataka"
  license "MIT"
  head "https://github.com/saikksub/karkataka.git", branch: "main"

  # cef-dll-sys builds CEF's C++ wrapper with CMake and Ninja.
  depends_on "cmake" => :build
  depends_on "ninja" => :build
  depends_on "rust" => :build
  depends_on :macos # Linux has never run
  depends_on "ffmpeg"

  def install
    # Chromium (CEF, about 135 MB) at the version in cef.lock; the script checks its SHA1.
    system "scripts/fetch-cef.sh", buildpath/".cef"
    # CEF only runs from inside an .app, so the app goes in libexec and bin runs it from there.
    system "cargo", "run", "-p", "karka", "--bin", "bundle-karka", "--", buildpath/"app", "--release"
    # Homebrew rewrites the install names of every library in the keg after `install`, which
    # CEF's prebuilt, signed libraries cannot take. So the app goes in as an archive, and
    # post_install (which runs after that step) unpacks it.
    libexec.mkpath
    system "tar", "-cf", libexec/"karka.app.tar", "-C", buildpath/"app", "karka.app"
    # A script, not a symlink: Homebrew links bin before post_install unpacks the app, and skips
    # a symlink whose target does not exist yet.
    bin.write_exec_script libexec/"karka.app/Contents/MacOS/karka"
  end

  post_install_steps do
    if_path_exists "karka.app.tar", base: :libexec do
      remove "karka.app", base: :libexec, recursive: true
      run "/usr/bin/tar", args: ["-xf", "{{libexec}}/karka.app.tar", "-C", "{{libexec}}"], writable_paths: ["{{libexec}}"]
      remove "karka.app.tar", base: :libexec
    end
  end

  test do
    system bin/"karka", "--version"
    system bin/"karka", "new", testpath/"video", "--size", "phone"
    system bin/"karka", "validate", testpath/"video"
  end
end
