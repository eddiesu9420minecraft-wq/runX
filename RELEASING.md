# Releasing runX

1. Update `version` in `Cargo.toml`, `CHANGELOG.md` and `docs/release-notes/v<version>.md`; run `cargo test --release`.
2. Commit, then tag and push: `git tag -a v<version> -m "runX v<version>"` and `git push origin main v<version>`.
3. The **Release** workflow tests and builds every platform, then creates a **draft** prerelease with the archives and `SHA256SUMS.txt`. A build fails if the tag and `Cargo.toml` version differ.
4. Download the draft's archives and sign each one with the Pikara release key (minisign, prehashed). The private key stays on the maintainer's machine and is never stored in this repository or its secrets:
   ```powershell
   npx @tauri-apps/cli signer sign -f <pikara-release.key> -p <password> runxc-<version>-<target>.zip
   ```
   This writes `<archive>.sig`; upload every `.sig` to the draft.
5. Verify every signature with the public key in [SECURITY.md](SECURITY.md), and check that `SHA256SUMS.txt` matches the uploaded files. Then publish the release.
6. Create Your World picks up the new release automatically. It installs only after the GitHub digest, `SHA256SUMS.txt` and the signature all pass.

Platforms listed as "untested" in the release notes must stay that way until they run on real hardware.
