# Making macOS trust the app

macOS opens a downloaded app without a warning when two things are true: a developer known to Apple signed it, and Apple has checked that very file (notarisation). Homebrew's own catalogue asks for the same since September 2026. Phoenix is not there yet: its builds are signed by nobody in particular (ad hoc). That is enough for macOS to run it, but not to open a copy that a browser marked as downloaded.

Everything else is ready. `tools/ci mac` signs with the certificate when it finds one, has the app and the disk image notarised, attaches the answer, and then checks both the way Gatekeeper checks a browser download. The cask loses the step that removes the mark. Without a certificate, nothing of this runs.

## What is needed

1. A membership of the [Apple Developer Program](https://developer.apple.com/programs/enroll/), 99 dollars a year. Apple checks the identity of the member and [does not accept people or organisations in embargoed countries](https://developer.apple.com/help/app-store-connect/reference/account-management/compliance-review/). The name of the member is what macOS shows.
2. A **Developer ID Application** certificate. Make a key and a request:

   ```sh
   openssl req -new -newkey rsa:2048 -nodes -keyout phoenix.key -out phoenix.csr -subj "/CN=Phoenix"
   ```

   Upload `phoenix.csr` under [Certificates](https://developer.apple.com/account/resources/certificates/add), download `developerID_application.cer`, and put both into one file with a password:

   ```sh
   openssl x509 -inform der -in developerID_application.cer -out phoenix.pem
   openssl pkcs12 -export -legacy -inkey phoenix.key -in phoenix.pem -out phoenix.p12
   ```

   Keep `phoenix.key` and `phoenix.p12` out of the repository.
3. A key for notarisation: [App Store Connect](https://appstoreconnect.apple.com/access/integrations/api), Team Keys, role Developer. The `.p8` file can be downloaded once.

## Where it goes

Five secrets of the repository, under Settings, Secrets and variables, Actions:

| Name | What |
|---|---|
| `APPLE_CERTIFICATE` | `base64 -i phoenix.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | the password of that file |
| `APPLE_API_KEY` | the text of the `.p8` file |
| `APPLE_API_KEY_ID` | the key's ID |
| `APPLE_API_ISSUER` | the issuer ID above the list of keys |

And in `.github/workflows/ci.yml`, the `mac` job hands them to its step:

```yaml
      - run: tools/ci mac
        env:
          APPLE_CERTIFICATE: ${{ secrets.APPLE_CERTIFICATE }}
          APPLE_CERTIFICATE_PASSWORD: ${{ secrets.APPLE_CERTIFICATE_PASSWORD }}
          APPLE_API_KEY: ${{ secrets.APPLE_API_KEY }}
          APPLE_API_KEY_ID: ${{ secrets.APPLE_API_KEY_ID }}
          APPLE_API_ISSUER: ${{ secrets.APPLE_API_ISSUER }}
```

The next tag is then notarised. From that version on, the updater also refuses a download that another developer signed.

This path has not run with a real certificate yet. Expect to look at the log of the first release.
