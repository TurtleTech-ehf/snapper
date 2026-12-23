#!/usr/bin/env python3
"""Build a small multilingual docs site and check published URLs.

Directory indexes end with a slash. Leaf pages are extensionless and have no
trailing slash. English is /docs/ and translations are /docs/is/ and /docs/pl/.
Sitemap loc/alternate, the HTML canonical URL, hreflang, and the language
selector must be that same URL. The check uses Sphinx's effective language
from ``-D language``, even when SPHINX_LANGUAGE disagrees.
"""

import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parents[1]
CONF_DIR = ROOT / "docs" / "source"
DOCS = "https://snapper.turtletech.us/docs/"
LOCALES = ("en", "is", "pl")
SITEMAP_NS = "http://www.sitemaps.org/schemas/sitemap/0.9"
XHTML_NS = "http://www.w3.org/1999/xhtml"

# SPHINX_LANGUAGE is intentionally not the locale Sphinx must publish.
BUILD_ENV = {
    "en": "pl",
    "is": None,
    "pl": "en",
}

PINNED = {
    ("en", "index"): "https://snapper.turtletech.us/docs/",
    ("en", "contributing/index"): "https://snapper.turtletech.us/docs/contributing/",
    ("en", "howto/pragmas"): "https://snapper.turtletech.us/docs/howto/pragmas",
    ("en", "changelog"): "https://snapper.turtletech.us/docs/changelog",
    ("is", "index"): "https://snapper.turtletech.us/docs/is/",
    ("is", "contributing/index"): "https://snapper.turtletech.us/docs/is/contributing/",
    ("is", "howto/pragmas"): "https://snapper.turtletech.us/docs/is/howto/pragmas",
    ("is", "changelog"): "https://snapper.turtletech.us/docs/is/changelog",
    ("pl", "index"): "https://snapper.turtletech.us/docs/pl/",
    ("pl", "contributing/index"): "https://snapper.turtletech.us/docs/pl/contributing/",
    ("pl", "howto/pragmas"): "https://snapper.turtletech.us/docs/pl/howto/pragmas",
    ("pl", "changelog"): "https://snapper.turtletech.us/docs/pl/changelog",
}

REQUIRED_PAGES = ("index", "contributing/index", "howto/pragmas", "changelog")
# Shibuya emits rel=alternate and og:url from the document layout. The
# generated index and search pages use the basic layout, which has the
# language selector and canonical URL but not those two tags.
UTILITY_PAGES = {"genindex", "search", "modindex"}
LABELS = {"English": "en", "Islenska": "is", "Polski": "pl"}

ERRORS = []


def check(condition, message):
    if not condition:
        ERRORS.append(message)


def expected_url(language, pagename):
    if pagename == "index" or pagename.endswith("/index"):
        suffix = pagename[: -len("index")]
    else:
        suffix = pagename
    root = DOCS if language == "en" else f"{DOCS}{language}/"
    return root + suffix


def write_fixture(source):
    files = {
        "index.rst": "Snapper\n=======\n\n.. toctree::\n\n   changelog\n   contributing/index\n   howto/pragmas\n",
        "changelog.rst": "Changelog\n=========\n\nRelease notes.\n",
        "contributing/index.rst": "Contributing\n============\n\nNested index.\n",
        "howto/pragmas.rst": "Pragmas\n=======\n\nLeaf page.\n",
    }
    for name, text in files.items():
        path = source / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")


def build_locale(language, source, outdir):
    env = os.environ.copy()
    env.pop("SPHINX_LANGUAGE", None)
    configured = BUILD_ENV[language]
    if configured is not None:
        env["SPHINX_LANGUAGE"] = configured
    command = [
        sys.executable,
        "-m",
        "sphinx",
        "build",
        "-q",
        "-E",
        "-b",
        "html",
        "-c",
        str(CONF_DIR),
        "-D",
        f"language={language}",
        "-d",
        str(outdir / ".doctrees"),
        str(source),
        str(outdir),
    ]
    completed = subprocess.run(
        command,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )
    if completed.returncode != 0:
        sys.stderr.write(completed.stdout)
        sys.stderr.write(completed.stderr)
        raise SystemExit(f"sphinx-build failed for {language}")
    return completed.stderr


def html_pages(outdir):
    pages = {}
    for path in sorted(outdir.rglob("*.html")):
        if any(part.startswith("_") for part in path.relative_to(outdir).parts):
            continue
        pagename = path.relative_to(outdir).with_suffix("").as_posix()
        text = path.read_text(encoding="utf-8")
        pages[pagename] = parse_html(text)
        pages[pagename]["file"] = path
    return pages


def parse_html(text):
    canonicals = re.findall(r'<link rel="canonical" href="([^"]*)"', text)
    alternates = dict(
        re.findall(
            r'<link rel="alternate" hreflang="([^"]+)" href="([^"]*)"',
            text,
        )
    )
    nav_block = re.search(
        r'<div class="nav-languages">.*?<ul>(.*?)</ul>',
        text,
        re.S,
    )
    nav = {}
    if nav_block:
        for href, label in re.findall(r'<a href="([^"]*)">([^<]*)</a>', nav_block.group(1)):
            code = LABELS.get(label.strip())
            if code:
                nav[code] = href
    lang = re.search(r'<html[^>]*\slang="([^"]+)"', text)
    og_url = re.search(r'<meta property="og:url" content="([^"]*)"', text)
    robots = re.search(r'<meta name="robots" content="([^"]*)"', text)
    return {
        "canonicals": canonicals,
        "hreflang": alternates,
        "nav": nav,
        "lang": lang.group(1) if lang else None,
        "og_url": og_url.group(1) if og_url else None,
        "robots": robots.group(1) if robots else None,
    }


def sitemap_entries(outdir):
    path = outdir / "sitemap.xml"
    check(path.is_file(), f"missing sitemap at {path}")
    if not path.is_file():
        return []
    root = ElementTree.parse(path).getroot()
    entries = []
    for url in root.findall(f"{{{SITEMAP_NS}}}url"):
        loc = url.find(f"{{{SITEMAP_NS}}}loc")
        alternates = {}
        for link in url.findall(f"{{{XHTML_NS}}}link"):
            alternates[link.get("hreflang")] = link.get("href")
        entries.append(
            {
                "loc": None if loc is None else loc.text,
                "alternates": alternates,
            }
        )
    return entries


def main():
    for key, url in PINNED.items():
        check(expected_url(*key) == url, f"oracle drifted for {key}: {expected_url(*key)} != {url}")

    with tempfile.TemporaryDirectory(prefix="snapper-doc-urls-") as temporary:
        source = Path(temporary) / "source"
        write_fixture(source)
        built = {}
        warnings = []
        for language in LOCALES:
            outdir = Path(temporary) / language
            warnings.append(build_locale(language, source, outdir))
            built[language] = {
                "pages": html_pages(outdir),
                "sitemap": sitemap_entries(outdir),
            }

        page_names = set(built["en"]["pages"])
        for language in LOCALES:
            pages = built[language]["pages"]
            check(
                set(pages) == page_names,
                f"{language} pages {sorted(pages)} != {sorted(page_names)}",
            )
            for pagename in REQUIRED_PAGES:
                check(pagename in pages, f"{language} did not build {pagename}")

            by_canonical = {}
            for entry in built[language]["sitemap"]:
                by_canonical.setdefault(entry["loc"], []).append(entry)
            listed = set(pages) - UTILITY_PAGES
            check(
                len(built[language]["sitemap"]) == len(listed),
                f"{language} sitemap has {len(built[language]['sitemap'])} urls, HTML has {len(listed)}",
            )

            for pagename, page in pages.items():
                url = expected_url(language, pagename)
                canonicals = page["canonicals"]
                check(canonicals == [url], f"{language} {pagename} canonical {canonicals!r} != {url}")
                if pagename not in UTILITY_PAGES or page["og_url"] is not None:
                    check(page["og_url"] == url, f"{language} {pagename} og:url {page['og_url']!r} != {url}")
                check(page["lang"] == language, f"{language} {pagename} html lang {page['lang']!r}")
                check(
                    page["file"].is_file() and page["file"].suffix == ".html",
                    f"{language} {pagename} was not written as an html file",
                )
                check(".html" not in url, f"{language} {pagename} url keeps a suffix: {url}")
                check("/en/" not in url, f"{language} {pagename} url inserts /en/: {url}")
                if pagename == "index" or pagename.endswith("/index"):
                    check(url.endswith("/"), f"{language} {pagename} index url {url}")
                    check(not url.endswith("/index") and not url.endswith("/index/"), url)
                else:
                    check(not url.endswith("/"), f"{language} {pagename} leaf url {url}")

                check(set(page["nav"]) == set(LOCALES), f"{language} {pagename} nav {sorted(page['nav'])}")
                if pagename not in UTILITY_PAGES or page["hreflang"]:
                    check(
                        set(page["hreflang"]) == set(LOCALES) - {language},
                        f"{language} {pagename} hreflang {sorted(page['hreflang'])}",
                    )
                matches = by_canonical.get(url, [])
                # Generated lists are not for search engines.
                if pagename in UTILITY_PAGES:
                    check(not matches, f"{language} {pagename} is in the sitemap")
                    check(page["robots"] == "noindex", f"{language} {pagename} robots {page['robots']!r}")
                else:
                    check(len(matches) == 1, f"{language} {pagename} sitemap loc matches {len(matches)}")
                    check(page["robots"] is None, f"{language} {pagename} robots {page['robots']!r}")
                alternates = matches[0]["alternates"] if matches else {}
                check(
                    pagename in UTILITY_PAGES or set(alternates) == set(LOCALES),
                    f"{language} {pagename} sitemap hreflang {sorted(alternates)}",
                )

                for other in LOCALES:
                    other_url = built[other]["pages"][pagename]["canonicals"]
                    other_canonical = other_url[0] if other_url else None
                    check(
                        page["nav"].get(other) == other_canonical,
                        f"{language} {pagename} nav {other} {page['nav'].get(other)!r} != {other_canonical}",
                    )
                    if other != language and (pagename not in UTILITY_PAGES or page["hreflang"]):
                        check(
                            page["hreflang"].get(other) == other_canonical,
                            f"{language} {pagename} hreflang {other} {page['hreflang'].get(other)!r} != {other_canonical}",
                        )
                    check(
                        pagename in UTILITY_PAGES or alternates.get(other) == other_canonical,
                        f"{language} {pagename} sitemap {other} {alternates.get(other)!r} != {other_canonical}",
                    )

        # Pinned pages are the nested index, the nested leaf, and the root.
        for (language, pagename), url in PINNED.items():
            canonicals = built[language]["pages"][pagename]["canonicals"]
            check(canonicals == [url], f"pinned {language} {pagename} -> {canonicals!r}")

    if ERRORS:
        sys.stderr.write("\n".join(ERRORS) + "\n")
        raise SystemExit(1)

    page_count = len(built["en"]["pages"])
    locale_count = len(LOCALES)
    listed_count = len(set(built["en"]["pages"]) - UTILITY_PAGES)
    reciprocal = page_count * locale_count * locale_count
    print(
        "ok: "
        f"{locale_count} locales, {page_count} pages, "
        f"{listed_count * locale_count} sitemap locs, "
        f"{reciprocal} reciprocal locale links"
    )
    unused = "".join(warnings).strip()
    if unused and os.environ.get("DOC_URL_WARNINGS"):
        sys.stderr.write(unused + "\n")


if __name__ == "__main__":
    main()
