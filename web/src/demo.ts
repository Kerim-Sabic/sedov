/** Two virtual phones side by side, in a virtual room of their own. */
import './demo.css';

const room = Math.random().toString(36).slice(2);
const phones = document.getElementById('phones')!;
for (const name of ['Phone A', 'Phone B']) {
  const frame = document.createElement('iframe');
  frame.src = `./?air=${room}&on`;
  frame.title = name;
  frame.allow = 'clipboard-write; web-share';
  phones.append(frame);
}
