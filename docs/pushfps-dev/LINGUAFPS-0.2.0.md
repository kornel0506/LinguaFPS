# Windows release setup

The Windows workflow uses the pinned official PushFPS 4.8.0 commit and a reviewed source patch.
Provide a verified HTTPS dependency archive with matching corresponding source. Set the Windows
dependency URL and SHA256 repository variables and configure the public release repository and
RSA verification key. Use the linguafps-production protected environment and set the private
signing key only as its environment secret. The configure script validates the reviewer rules
before setting the key. Run a build-only dispatch before approving the production workflow.
End users download signed public release assets without a GitHub access token.
