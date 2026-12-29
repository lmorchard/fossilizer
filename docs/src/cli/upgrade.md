# The `upgrade` command

The `upgrade` command is used to upgrade the database and perform any other
necessary changes after downloading a new version of Fossilizer.

Commands that read or write the database (`import`, `build`, `serve`, and the
`mastodon` subcommands) upgrade an existing database before they start, so in
practice you usually do not need to run `upgrade` yourself. `init` is skipped
because no database exists yet, and a missing database is never created by the
automatic upgrade. Pass `--no-upgrade` to any command to skip it and inspect or
migrate by hand:

```bash
cd my-mastodon-site
fossilizer --no-upgrade build
fossilizer upgrade
```

## Automatic Data Migration

Fossilizer automatically handles some data format migrations when reading from the database. For example, if you have data imported with an older version, the newer version will transparently upgrade the internal format when generating your site.

This means you generally don't need to re-import your data when upgrading Fossilizer - just run `upgrade` and rebuild your site.
