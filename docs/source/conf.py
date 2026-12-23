import os
from pathlib import Path
from xml.etree import ElementTree

from docutils import nodes

project = "snapper"
copyright = '2026--present, <a href="https://rgoswami.me">Rohit Goswami</a>'
author = "Rohit Goswami"
release = "0.13.6"
html_logo = "../../site-svelte/static/snapper-mark.webp"

extensions = [
    "myst_parser",
    "sphinx_sitemap",
    "sphinx.ext.intersphinx",
]

templates_path = ["_templates"]
exclude_patterns = []

# -- i18n (Sphinx gettext + sphinx-intl) --
locale_dirs = ["../locale/"]
gettext_compact = False
language = os.environ.get("SPHINX_LANGUAGE", "en")

html_theme = "shibuya"
html_static_path = ["_static"]
html_favicon = "_static/favicon.ico"
html_css_files = ["custom.css"]

# Public site: English is /docs/, translations are /docs/<lang>/.
# Directory indexes end with "/". Leaf pages are extensionless and have no
# trailing slash. Those are the URLs that answer HTTP 200.
DOCS_SITE = "https://snapper.turtletech.us/docs/"
PUBLISHED_LOCALES = ("en", "is", "pl")
SITEMAP_NS = "http://www.sitemaps.org/schemas/sitemap/0.9"
XHTML_NS = "http://www.w3.org/1999/xhtml"

# sphinx-sitemap reads this root and inserts {lang} itself. html_baseurl is the
# locale root and is realigned to Sphinx's effective language in config-inited,
# including a `-D language` override of the value imported above.
site_url = DOCS_SITE
html_baseurl = DOCS_SITE if language == "en" else f"{DOCS_SITE}{language}/"
html_extra_path = ["robots.txt", "llms.txt"]
sitemap_locales = list(PUBLISHED_LOCALES)
sitemap_url_scheme = "{lang}{link}"
# Lists that Sphinx generates are no pages to land on. extra-head.html asks
# search engines to leave them out as well.
sitemap_excludes = ["genindex.html", "search.html"]

PREVIEW_IMAGE = "https://snapper.turtletech.us/og-card.png"
DESCRIPTION_LENGTH = 160


def published_page_path(pagename):
    """Path of one page under its locale root."""
    if pagename == "index" or pagename.endswith("/index"):
        return pagename[: -len("index")]
    return pagename


def published_url(language, pagename):
    """Absolute public URL of one page in one locale."""
    code = language or "en"
    root = DOCS_SITE if code == "en" else f"{DOCS_SITE}{code}/"
    return root + published_page_path(pagename)


def apply_effective_language(app, config):
    config.html_baseurl = published_url(config.language, "index")


def publish_page_urls(app, pagename, templatename, context, doctree):
    """Canonical, hreflang, and the language selector share one URL per locale."""
    if app.builder.name != "html":
        return
    context["pageurl"] = published_url(app.config.language, pagename)
    context["languages"] = [
        (label, published_url(code, pagename), code)
        for label, _pattern, code in context.get("languages") or ()
    ]

    def i18n_link(pattern):
        return pattern

    context["i18n_link"] = i18n_link


def page_description(doctree):
    """The first sentences of a page, for search results and link previews."""
    text = ""
    for paragraph in doctree.findall(nodes.paragraph):
        if any(isinstance(paragraph.parent, kind) for kind in (nodes.field_body, nodes.entry)):
            continue
        text = f"{text} {' '.join(paragraph.astext().split())}".strip()
        if len(text) >= DESCRIPTION_LENGTH // 2:
            break
    if len(text) <= DESCRIPTION_LENGTH:
        return text
    return text[:DESCRIPTION_LENGTH].rsplit(" ", 1)[0].rstrip(".,;:") + " …"


def describe_pages(app, pagename, templatename, context, doctree):
    """Fill the description and the preview image that the theme prints."""
    if app.builder.name != "html" or doctree is None:
        return
    meta = dict(context.get("meta") or {})
    meta.setdefault("description", page_description(doctree))
    meta.setdefault("cover", PREVIEW_IMAGE)
    context["meta"] = meta
    # Sphinx marks the captions of a table of contents as headings without a level.
    if context.get("body"):
        context["body"] = context["body"].replace('role="heading">', 'role="heading" aria-level="2">')


def _language_and_pagename(url):
    if not url.startswith(DOCS_SITE):
        return None
    rest = url[len(DOCS_SITE) :]
    code = "en"
    for locale in PUBLISHED_LOCALES:
        prefix = f"{locale}/"
        if rest.startswith(prefix):
            code = locale
            rest = rest[len(prefix) :]
            break
    if rest.endswith(".html"):
        rest = rest[: -len(".html")]
    return code, rest


def publish_sitemap_urls(app, exception):
    """Map sitemap loc and alternates onto the same URLs as the HTML."""
    if exception is not None or app.builder.name != "html":
        return
    sitemap = Path(app.outdir) / app.config.sitemap_filename
    if not sitemap.is_file():
        return
    ElementTree.register_namespace("", SITEMAP_NS)
    ElementTree.register_namespace("xhtml", XHTML_NS)
    tree = ElementTree.parse(sitemap)
    for loc in tree.findall(f".//{{{SITEMAP_NS}}}loc"):
        parsed = _language_and_pagename(loc.text or "")
        if parsed is not None:
            loc.text = published_url(*parsed)
    for link in tree.findall(f".//{{{XHTML_NS}}}link"):
        parsed = _language_and_pagename(link.get("href") or "")
        if parsed is not None:
            link.set("href", published_url(*parsed))
    tree.write(sitemap, xml_declaration=True, encoding="utf-8")


def setup(app):
    app.connect("config-inited", apply_effective_language)
    # After Shibuya and sphinx-sitemap fill the page context.
    app.connect("html-page-context", publish_page_urls, priority=800)
    app.connect("html-page-context", describe_pages, priority=800)
    # After sphinx-sitemap writes file links such as en/howto/pragmas.html.
    app.connect("build-finished", publish_sitemap_urls, priority=900)

html_theme_options = {
    "accent_color": "teal",
    "dark_code": True,
    "globaltoc_expand_depth": 2,
    "github_url": "https://github.com/TurtleTech-ehf/snapper",
    "nav_links": [
        {"title": "Community", "url": "https://snapper.turtletech.us/community/"},
        {"title": "Directory", "url": "https://snapper.turtletech.us/community/sites/"},
    ],
    "logo_target": "https://snapper.turtletech.us/",
}

# Shibuya language selector. publish_page_urls() replaces each pattern with
# the public URL of the page being rendered.
html_context = {
    "source_type": "github",
    "source_user": "TurtleTech-ehf",
    "source_repo": "snapper",
    "source_version": "main",
    "source_docs_path": "/docs/source/",
    "languages": [
        ("English", "/docs/%s", "en"),
        ("Islenska", "/docs/is/%s", "is"),
        ("Polski", "/docs/pl/%s", "pl"),
    ],
}

# Anchors for the generated CLI reference, whose overview links to each
# `## snapper <subcommand>` heading.
myst_heading_anchors = 2
# The changelog and the generated CLI reference skip heading levels by design.
suppress_warnings = ["myst.header"]

myst_enable_extensions = [
    "colon_fence",
    "deflist",
]

intersphinx_mapping = {}

source_suffix = {
    ".rst": "restructuredtext",
    ".md": "markdown",
}
