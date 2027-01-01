import sites from '#lib/community.json';

// Keep the example strip small even when the directory grows.
export function load() {
  const featured = new Set(['https://femtolab.science/', 'https://rgoswami.me/']);
  return {
    examples: sites.filter(
      site => featured.has(site.url) || site.description === 'Issue tracker documentation',
    ),
  };
}
