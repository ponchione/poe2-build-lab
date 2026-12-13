// eslint-disable-next-line no-console
export function render(node) {
  // explanatory comment stripped
  const url = 'http://127.0.0.1:3737/api/health';
  return `${url}:${node.id}`; /* trailing stripped */
}
