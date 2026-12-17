import type { Asset } from '../assets/api';
import { Latest } from '../core/latest.svelte';
import { sectionName, type Schema } from '../core/schema';
import { search, type EntryHit, type Found } from './api';
import { t } from '../i18n/index.svelte';

/** Whether the search over the page is open, from anywhere. */
export const searchBox = $state({ open: false });

/** A line of the results, what Enter opens. */
export type Hit =
	{ kind: 'entry'; entry: EntryHit } | { kind: 'asset'; asset: Asset };

/** The results under a heading: a section's entries, or the files. */
type HitGroup = { key: string; name: string; hits: Hit[] };

/**
 * The search of the studio as you type: it asks the server a moment
 * after the last key, shows only the answer of the newest words, and
 * keeps which line the arrow keys chose.
 */
export class Search {
	q = $state('');
	#latest = new Latest();
	/** the chosen line, an index of `hits` */
	selected = $state(0);
	/** entries by section, in the order of their best one, then files */
	groups = $state.raw<HitGroup[]>([]);

	#schema: Schema;

	constructor(schema: Schema) {
		this.#schema = schema;
	}

	get loading(): boolean {
		return this.#latest.loading;
	}

	get error(): string {
		return this.#latest.error;
	}

	/** The lines of all groups, in their order. */
	get hits(): Hit[] {
		return this.groups.flatMap(g => g.hits);
	}

	/** Searches the words in a site after a moment. */
	type(q: string, site: string) {
		this.q = q;
		if (!q.trim()) {
			this.#latest.stop();
			this.groups = [];
			return;
		}
		this.#latest.later(
			() => search(q, site),
			found => {
				this.groups = group(this.#schema, found);
				this.selected = 0;
			},
		);
	}

	/** Moves the chosen line up or down, around at the ends. */
	move(by: number) {
		const n = this.hits.length;
		if (n) this.selected = (this.selected + by + n) % n;
	}

	stop() {
		this.#latest.stop();
	}
}

function group(schema: Schema, found: Found): HitGroup[] {
	const out: HitGroup[] = [];
	const bySection = new Map<string, HitGroup>();
	for (const entry of found.entries) {
		let g = bySection.get(entry.section);
		if (!g) {
			g = {
				key: entry.section,
				name: sectionName(schema, entry.section),
				hits: [],
			};
			bySection.set(entry.section, g);
			out.push(g);
		}
		g.hits.push({ kind: 'entry', entry });
	}
	if (found.assets.length) {
		const hits = found.assets.map(asset => ({ kind: 'asset', asset }));
		// a key no section handle has
		out.push({
			key: ' assets',
			name: t('search.assets'),
			hits: hits as Hit[],
		});
	}
	return out;
}

/**
 * A text in parts, `hit` where it has a word of the search, to show
 * what matched.
 */
export function highlight(
	text: string,
	q: string,
): { text: string; hit: boolean }[] {
	const words = q
		.split(/\s+/)
		.filter(w => w)
		.map(w => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
	if (!words.length) return [{ text, hit: false }];
	// at the start of a word, like the server finds them
	const re = new RegExp(`(?<![\\p{L}\\p{N}])(${words.join('|')})`, 'giu');
	// the words are the odd parts of the split
	return text
		.split(re)
		.map((t, i) => ({ text: t, hit: i % 2 === 1 }))
		.filter(p => p.text);
}
