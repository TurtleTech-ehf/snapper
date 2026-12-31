(function () {
  "use strict";
  var mc = typeof navigator !== "undefined" ? navigator.modelContext : null;
  if (!mc || typeof mc.registerTool !== "function") return;
  if (window.__snapperWebMcpRegistered) return;
  window.__snapperWebMcpRegistered = true;

  var FORMATS = [
    { id: "org", name: "Org-mode", extensions: [".org"] },
    { id: "latex", name: "LaTeX", extensions: [".tex", ".latex", ".ltx"] },
    { id: "markdown", name: "Markdown", extensions: [".md", ".markdown", ".mkd", ".mdx"] },
    { id: "rst", name: "reStructuredText", extensions: [".rst", ".rest"] },
    { id: "plaintext", name: "Plain text", extensions: [".txt", ".text"] },
    { id: "typst", name: "Typst", extensions: [".typ", ".typst"] },
    { id: "asciidoc", name: "AsciiDoc", extensions: [".adoc", ".asciidoc"] }
  ];

  var tools = [
    {
      name: "get_snapper_overview",
      description: "Return product metadata, install commands, WebAssembly app URL, and discovery endpoints for Snapper.",
      annotations: { readOnlyHint: true },
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      execute: async function () {
        return {
          name: "Snapper",
          operator: "TurtleTech ehf.",
          license: "MIT",
          home: "https://snapper.turtletech.us/",
          webApp: "https://app.snapper.turtletech.us/",
          docs: "https://snapper.turtletech.us/docs/",
          readerToggleScript: "https://snapper.turtletech.us/sembr.js",
          install: {
            cargo: "cargo install snapper-fmt",
            vscode: "https://marketplace.visualstudio.com/items?itemName=TurtleTech.snapper",
            android: "https://play.google.com/store/apps/details?id=us.turtletech.snapper"
          },
          discovery: {
            agentSkills: "https://snapper.turtletech.us/.well-known/agent-skills/index.json",
            apiCatalog: "https://snapper.turtletech.us/.well-known/api-catalog",
            markdownGuide: "https://snapper.turtletech.us/llms.txt"
          }
        };
      }
    },
    {
      name: "list_supported_formats",
      description: "List prose markup formats supported by Snapper semantic line break formatting.",
      annotations: { readOnlyHint: true },
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      execute: async function () {
        return {
          formats: FORMATS,
          languages: ["en", "de", "fr", "is", "pl"],
          neuralLanguages: ["en", "de", "fr"]
        };
      }
    },
    {
      name: "get_web_reader_toggle_snippet",
      description: "Return the script tag and integration guide URL for the Snapper semantic line break web reader toggle.",
      annotations: { readOnlyHint: true },
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      execute: async function () {
        return {
          scriptTag: '<script defer src="https://snapper.turtletech.us/sembr.js"></script>',
          guideUrl: "https://snapper.turtletech.us/docs/howto/web-reader-toggle",
          communityDirectory: "https://snapper.turtletech.us/community/sites/"
        };
      }
    }
  ];

  for (var i = 0; i < tools.length; i++) {
    try {
      mc.registerTool(tools[i]);
    } catch (_err) {
      // Ignore duplicate registration across client navigations.
    }
  }
})();
