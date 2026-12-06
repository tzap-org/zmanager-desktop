# Mac App Store build

The App Store distribution is built separately from the direct-download
Developer ID release. Its app bundle uses App Sandbox entitlements and a
numeric marketing version. The `.pkg` is an upload package for App Store
Connect; testers receive approved builds through TestFlight.

## Local build

To build and exercise the sandboxed app without provisioning profiles:

```sh
ZMANAGER_TZAP_BUILD_ENV=staging \
ZMANAGER_TZAP_SERVER_BASE_URL=https://staging.tzap.org \
scripts/build-macos.sh --no-install --arch arm64 --profile local \
  --distribution app-store --bundle app
```

To create the signed upload package, set `ZMANAGER_APP_STORE_PROFILE_DIR` to a
directory containing one `.provisionprofile` or `.mobileprovision` file for
the main app and each embedded app extension, and make the matching Apple
Distribution and Mac Installer Distribution certificates available in
Keychain. Then run:

```sh
ZMANAGER_TZAP_BUILD_ENV=staging \
ZMANAGER_TZAP_SERVER_BASE_URL=https://staging.tzap.org \
ZMANAGER_APP_STORE_PROFILE_DIR=/path/to/profiles \
scripts/build-macos.sh --no-install --arch arm64 --profile local \
  --distribution app-store --bundle pkg
```

Use `ZMANAGER_APP_STORE_VERSION` to override the default numeric version
derived from `package.json` (for example, `1.2.11`). The build number comes
from `ZMANAGER_BUILD_NUMBER` or the current Git revision count.

## GitHub Actions

Run **Actions → macOS App Store Package → Run workflow** on the intended
revision and enter the numeric App Store version. The workflow builds an
arm64 `.pkg` and uploads it as a 90-day Actions artifact. Downloading an
Actions artifact requires read access to the repository; it is not a public
download link.

Configure these repository or organization secrets before running the
workflow:

- `MACOS_APP_STORE_DISTRIBUTION_P12_BASE64`
- `MACOS_APP_STORE_DISTRIBUTION_P12_PASSWORD`
- `MACOS_APP_STORE_INSTALLER_P12_BASE64`
- `MACOS_APP_STORE_INSTALLER_P12_PASSWORD`
- `MACOS_APP_STORE_INSTALLER_IDENTITY` (optional; defaults to the first
  matching identity imported from the installer certificate)
- `MACOS_APP_STORE_APP_PROFILE_BASE64`
- `MACOS_APP_STORE_FINDER_PROFILE_BASE64`
- `MACOS_APP_STORE_PREVIEW_PROFILE_BASE64`
- `MACOS_APP_STORE_THUMBNAIL_PROFILE_BASE64`

The four profiles must be App Store distribution profiles whose application
identifiers match the main app, Finder Sync, Quick Look Preview, and Quick Look
Thumbnail bundle identifiers. The App Store workflow does not upload to App
Store Connect. Download the package and upload it with Transporter or Xcode,
then select the processed build in App Store Connect for TestFlight or review.
