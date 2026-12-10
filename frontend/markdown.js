import MarkdownIt from 'markdown-it/browser';

const markdown = new MarkdownIt({html: false, linkify: true, breaks: true});
markdown.validateLink = url => /^https?:\/\//i.test(url);

markdown.renderer.rules.link_open = (tokens, index, options, env, renderer) => {
  tokens[index].attrSet('target', '_blank');
  tokens[index].attrSet('rel', 'noopener noreferrer');
  return renderer.renderToken(tokens, index, options);
};

// Show image descriptions without requesting resources mentioned by the model.
markdown.renderer.rules.image = (tokens, index, options, env, renderer) => {
  const alt = renderer.renderInlineAsText(tokens[index].children, options, env);
  return markdown.utils.escapeHtml(alt);
};

markdown.renderer.rules.table_open = () => '<div class="table-scroll"><table>\n';
markdown.renderer.rules.table_close = () => '</table></div>\n';

// Use the app stylesheet for column alignment under Tauri's content policy.
for (const tag of ['th_open', 'td_open']) {
  markdown.renderer.rules[tag] = (tokens, index) => {
    const align = tokens[index].attrGet('style');
    const className = {'text-align:right': 'align-right', 'text-align:center': 'align-center'}[align];
    return className ? `<${tokens[index].tag} class="${className}">` : `<${tokens[index].tag}>`;
  };
}

export function renderMarkdown(text) {
  return markdown.render(text);
}
