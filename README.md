# imap-ntfy

Flagged IMAP emails -> [ntfy](https://github.com/binwiederhier/ntfy).  Pairs nicely with [Stalwart](https://github.com/stalwartlabs/stalwart) and [putsieve.sh](https://codeberg.org/mwinters/putsieve.sh).

(Because n8n [doesn't support IMAP flags](https://community.n8n.io/t/feature-request-imap-enhanced-trigger-node-with-custom-flag-keyword-support/269045)).

```shell
export IMAP_HOST="mail.example.com"
# default
#export IMAP_PORT=993
export IMAP_USER="you"
export IMAP_PASS="secret"
export IMAP_FLAG="myflag"
# single-folder mode (default)
export IMAP_MAILBOX="INBOX/foo"
# or scan all folders instead
#export IMAP_ALL_MAILBOXES="true"
export NTFY_ENDPOINT="https://ntfy.example.com"
export NTFY_BEARER="tk_abcdefg"
export NTFY_TOPIC="foo"
# default
#export NTFY_PRIORITY=3
export DB_PATH="foo.sqlite"
export OUTPUT_VERBOSE="true"

./imap-ntfy
```
or
```shell
podman pull quay.io/mwinters0/imap-ntfy:0.1.0-001
```
