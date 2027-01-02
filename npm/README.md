# Snapper server wrapper source

This directory contains wrapper source for Snapper's Model Context Protocol (MCP) server.
It stays private in this repository rather than publishing on npm as an installation channel.

## Supported installation

```bash
snapper mcp
```

Published `snapper` / `snapper-fmt` binaries include the MCP server (`mcp` is a default Cargo feature).
Agents should call this server or the `snapper` CLI instead of applying [sembr.org](https://sembr.org/) / [sembr/skills](https://github.com/sembr/skills) wrapping by hand.

From source with `--no-default-features`, rebuild with MCP:

```bash
cargo install snapper-fmt --features mcp
```

## MCP client configuration

Add to your MCP configuration:

```json
{
  "mcpServers": {
    "snapper": {
      "command": "snapper",
      "args": ["mcp"]
    }
  }
}
```

## Tools

| Tool | Behavior |
|---|---|
| `format_text` | Formats text with semantic line breaks (Org, LaTeX, Markdown, reStructuredText, Typst, plaintext; `clause_breaks`, `range`, `max_width`). |
| `detect_format` | Detects document format from content. |
| `check_formatting` | Reports `would_reformat` (matching CLI `--check`) plus fused, wrapped, and long line diagnostics. |
| `split_sentences` | Splits text into individual sentences. |

## Links

- [Documentation](https://snapper.turtletech.us/docs/)
- [GitHub](https://github.com/TurtleTech-ehf/snapper)
