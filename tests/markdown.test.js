import {expect, test} from 'bun:test';
import {renderMarkdown} from '../frontend/markdown.js';

test('renders headings, nested lists, quotes, and inline formatting', () => {
  const html = renderMarkdown('# Plan\n\n1. **First**\n   - *Nested* with `code`\n\n> ~~Old~~');
  for (const tag of ['h1', 'ol', 'ul', 'li', 'strong', 'em', 'code', 'blockquote', 's']) {
    expect(html).toContain(`<${tag}>`);
  }
});

test('preserves indentation and escapes markup inside fenced code', () => {
  const html = renderMarkdown(['```html', '  <em>literal</em>', '```'].join('\n'));
  expect(html).toContain('<pre><code class="language-html">  &lt;em&gt;literal&lt;/em&gt;\n</code></pre>');
});

test('renders aligned table headers and cells', () => {
  const html = renderMarkdown('| Name | Count |\n| :---: | ---: |\n| Demo | 2 |');
  expect(html).toContain('<div class="table-scroll"><table>');
  expect(html).toContain('<th class="align-center">Name</th>');
  expect(html).toContain('<td class="align-right">2</td>');
});

test('renders web links while treating raw HTML, other schemes, and images as text', () => {
  const html = renderMarkdown([
    '[Docs](https://example.com/docs)',
    '<details>literal HTML</details>',
    '[local](file:///tmp/example)',
    '![Diagram & notes](https://example.com/image.png)',
  ].join('\n\n'));
  expect(html).toContain('<a href="https://example.com/docs" target="_blank" rel="noopener noreferrer">Docs</a>');
  expect(html).toContain('&lt;details&gt;literal HTML&lt;/details&gt;');
  expect(html).not.toContain('href="file:');
  expect(html).not.toContain('<img');
  expect(html).toContain('Diagram &amp; notes');
});
