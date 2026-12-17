import type { Field } from '../core/schema';

// kinds whose editor has no place for the errors inside its value (a
// cell of a table, a link of a navigation, a text)
const ROWS = ['table', 'navigation', 'texts'];

/**
 * The errors inside the value of a field whose editor can't show them,
 * to show under it with where they are: `#2 url: …`.
 */
export function rowErrors(
	field: Field,
	errors: Record<string, string>,
	path: string,
): string[] {
	if (!ROWS.includes(field.kind)) return [];
	return Object.entries(errors)
		.filter(([p]) => p.startsWith(path + '.'))
		.map(([p, message]) => {
			const at = p
				.slice(path.length + 1)
				.split('.')
				.map(s => (/^\d+$/.test(s) ? `#${+s + 1}` : s))
				.join(' ');
			return `${at}: ${message}`;
		});
}
