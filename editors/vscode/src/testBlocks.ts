// Real code gets a background of its own, and test code keeps the theme's: the `.test({ .. })`
// and `.benchmark({ .. })` attributes after a function, and the top-level `test({ .. })` and
// `benchmark({ .. })`, are the lines left unpainted.
//
// A highlighter cannot do this. A TextMate scope or a semantic token sets a foreground
// colour and a font style and nothing else, so it is a decoration, laid over lines by the
// extension. *Which* lines are test code is the language server's to say (`aipl/testBlocks`,
// answered from the parse), so what is left alone is what the compiler calls a test block, and
// no regular expression in this file has to guess where one ends.
//
// A decoration paints whole lines, so a line is left alone only when everything on it is test
// code: the line `fn f() { 1 }.test({` holds a function as well and is painted.

import * as fs from 'fs';
import * as path from 'path';
import * as vscode from 'vscode';
import { LanguageClient } from 'vscode-languageclient/node';

const REQUEST = 'aipl/testBlocks';
const SETTING = 'codeBackground';
// How long after the last keystroke the ranges are asked for again.
const DEBOUNCE_MS = 200;

export function showTestBlocks(context: vscode.ExtensionContext, client: LanguageClient): void {
	let decorations = decorationTypes();
	context.subscriptions.push({ dispose: () => decorations?.dispose() });

	// The lines each editor last had painted, for a document that is mid-edit and so has no
	// answer for a moment: they stay as they were rather than flicker.
	const pending = new Map<string, NodeJS.Timeout>();

	const refresh = async (editor: vscode.TextEditor): Promise<void> => {
		if (editor.document.languageId !== 'aipl' || !decorations) {
			return;
		}
		const version = editor.document.version;
		let ranges: vscode.Range[] | null;
		try {
			const answer = await client.sendRequest<LspRange[] | null>(REQUEST, {
				textDocument: { uri: editor.document.uri.toString() },
			});
			ranges = answer ? answer.map(toRange) : null;
		} catch {
			// A server that predates the request, or one that has stopped: no decoration, and
			// nothing worth an error popup per keystroke.
			return;
		}
		// The text moved on while the server was answering; the next refresh has the answer
		// for it.
		if (!ranges || editor.document.version !== version || !decorations) {
			return;
		}
		editor.setDecorations(decorations.background, codeLines(editor.document, ranges));
		editor.setDecorations(decorations.ruler, ranges);
	};

	const refreshAll = (): void => {
		for (const editor of vscode.window.visibleTextEditors) {
			void refresh(editor);
		}
	};

	// The colour comes from the theme and the setting, neither of which is read until it is
	// needed, so a change to either rebuilds the decoration and repaints.
	const rebuild = (): void => {
		decorations?.dispose();
		decorations = decorationTypes();
		refreshAll();
	};

	context.subscriptions.push(
		vscode.window.onDidChangeVisibleTextEditors(refreshAll),
		vscode.window.onDidChangeActiveColorTheme(rebuild),
		vscode.workspace.onDidChangeConfiguration((change) => {
			if (
				change.affectsConfiguration(`aipl.${SETTING}`) ||
				change.affectsConfiguration('workbench.colorTheme') ||
				change.affectsConfiguration('workbench.colorCustomizations')
			) {
				rebuild();
			}
		}),
		vscode.workspace.onDidChangeTextDocument((change) => {
			const key = change.document.uri.toString();
			clearTimeout(pending.get(key));
			pending.set(
				key,
				setTimeout(() => {
					pending.delete(key);
					for (const editor of vscode.window.visibleTextEditors) {
						if (editor.document === change.document) {
							void refresh(editor);
						}
					}
				}, DEBOUNCE_MS),
			);
		}),
		{ dispose: () => pending.forEach((timer) => clearTimeout(timer)) },
	);
	refreshAll();
}

interface LspRange {
	start: { line: number; character: number };
	end: { line: number; character: number };
}

function toRange(range: LspRange): vscode.Range {
	return new vscode.Range(
		range.start.line,
		range.start.character,
		range.end.line,
		range.end.character,
	);
}

// Every line of `document` except those that hold nothing but test code, each as an empty
// range at the start of the line, which is what a whole-line decoration wants. A line that
// holds a function and the start of its `.test(` is code.
export function codeLines(document: vscode.TextDocument, ranges: vscode.Range[]): vscode.Range[] {
	const testOnly = new Set<number>();
	for (const range of ranges) {
		for (let line = range.start.line; line <= range.end.line; line++) {
			const text = document.lineAt(line).text;
			const before = line === range.start.line ? text.slice(0, range.start.character) : '';
			const after = line === range.end.line ? text.slice(range.end.character) : '';
			if (before.trim() === '' && after.trim() === '') {
				testOnly.add(line);
			}
		}
	}
	const code: vscode.Range[] = [];
	for (let line = 0; line < document.lineCount; line++) {
		if (!testOnly.has(line)) {
			code.push(new vscode.Range(line, 0, line, 0));
		}
	}
	return code;
}

// The two decorations for the colour the setting and theme give, or none when it is turned off:
// the background laid over code, and a mark in the scrollbar's overview ruler beside the test
// blocks, which is where they are, since the background no longer says so. A decoration cannot
// reach the minimap, which is drawn only for decorations the editor itself makes (find matches,
// selections, diagnostics).
interface Decorations {
	background: vscode.TextEditorDecorationType;
	ruler: vscode.TextEditorDecorationType;
	dispose(): void;
}

function decorationTypes(): Decorations | undefined {
	const colours = colourOf(vscode.workspace.getConfiguration('aipl').get<string>(SETTING) ?? '');
	if (!colours) {
		return undefined;
	}
	const background = vscode.window.createTextEditorDecorationType({
		isWholeLine: true,
		backgroundColor: colours.background,
	});
	const ruler = vscode.window.createTextEditorDecorationType({
		overviewRulerColor: colours.ruler,
		overviewRulerLane: vscode.OverviewRulerLane.Full,
	});
	return {
		background,
		ruler,
		dispose: () => {
			background.dispose();
			ruler.dispose();
		},
	};
}

interface Colours {
	background: string;
	ruler: string;
}

// What `setting` asks for: nothing (`none`), a colour written out, or — when empty — a
// slightly lighter version of the theme's background.
function colourOf(setting: string): Colours | undefined {
	const written = setting.trim();
	if (written === 'none') {
		return undefined;
	}
	if (written !== '') {
		return { background: written, ruler: written };
	}
	const base = themeBackground();
	const lightness = base.lightness;
	// Lighter, unless there is no room above: a near-white theme goes darker instead, as
	// subtly.
	const up = lightness <= 0.97;
	const background = hsl({ ...base, lightness: clamp(lightness + (up ? 0.04 : -0.035)) });
	// The overview ruler is a thin strip beside a scrollbar, where a shade this close to the
	// background would not show, so it takes a stronger one on the contrasting side.
	const ruler = hsl({ ...base, lightness: clamp(lightness + (lightness > 0.5 ? -0.3 : 0.3)) }, 0.7);
	return { background, ruler };
}

interface Hsl {
	hue: number;
	saturation: number;
	lightness: number;
}

function clamp(value: number): number {
	return Math.min(1, Math.max(0, value));
}

function hsl({ hue, saturation, lightness }: Hsl, alpha = 1): string {
	return `hsla(${Math.round(hue)}, ${Math.round(saturation * 100)}%, ${Math.round(lightness * 100)}%, ${alpha})`;
}

// The background of the active theme as hue, saturation and lightness: what the user set in
// `workbench.colorCustomizations` (the entry for this theme first), else what the theme file
// says, else the editor's default for the kind of theme it is.
function themeBackground(): Hsl {
	const found = customizedBackground() ?? declaredBackground();
	return parseHex(found) ?? parseHex(kindDefault()) ?? { hue: 0, saturation: 0, lightness: 0.12 };
}

function kindDefault(): string {
	switch (vscode.window.activeColorTheme.kind) {
		case vscode.ColorThemeKind.Light:
			return '#ffffff';
		case vscode.ColorThemeKind.HighContrastLight:
			return '#ffffff';
		case vscode.ColorThemeKind.HighContrast:
			return '#000000';
		default:
			return '#1e1e1e';
	}
}

function customizedBackground(): string | undefined {
	const customizations = vscode.workspace
		.getConfiguration('workbench')
		.get<Record<string, unknown>>('colorCustomizations');
	if (!customizations) {
		return undefined;
	}
	const theme = currentThemeName();
	const scoped = theme ? customizations[`[${theme}]`] : undefined;
	for (const colours of [scoped, customizations]) {
		const value = (colours as Record<string, unknown> | undefined)?.['editor.background'];
		if (typeof value === 'string') {
			return value;
		}
	}
	return undefined;
}

function currentThemeName(): string | undefined {
	return vscode.workspace.getConfiguration('workbench').get<string>('colorTheme');
}

// The `editor.background` of the active theme's own file, following its `include` chain.
function declaredBackground(): string | undefined {
	const name = currentThemeName();
	for (const extension of vscode.extensions.all) {
		const themes = (extension.packageJSON?.contributes?.themes ?? []) as Array<{
			id?: string;
			label?: string;
			path?: string;
		}>;
		for (const theme of themes) {
			if ((theme.id === name || theme.label === name) && theme.path) {
				return backgroundIn(path.join(extension.extensionPath, theme.path), 0);
			}
		}
	}
	return undefined;
}

function backgroundIn(file: string, depth: number): string | undefined {
	if (depth > 5) {
		return undefined;
	}
	let theme: { colors?: Record<string, unknown>; include?: string };
	try {
		theme = JSON.parse(withoutJsonComments(fs.readFileSync(file, 'utf8')));
	} catch {
		return undefined;
	}
	const own = theme.colors?.['editor.background'];
	if (typeof own === 'string') {
		return own;
	}
	return theme.include ? backgroundIn(path.join(path.dirname(file), theme.include), depth + 1) : undefined;
}

// Theme files are JSON with comments and trailing commas, which `JSON.parse` refuses.
export function withoutJsonComments(text: string): string {
	let out = '';
	let inString = false;
	for (let i = 0; i < text.length; i++) {
		const c = text[i];
		if (inString) {
			out += c;
			if (c === '\\') {
				out += text[++i] ?? '';
			} else if (c === '"') {
				inString = false;
			}
		} else if (c === '"') {
			inString = true;
			out += c;
		} else if (c === '/' && text[i + 1] === '/') {
			while (i < text.length && text[i] !== '\n') {
				i++;
			}
			out += '\n';
		} else if (c === '/' && text[i + 1] === '*') {
			i += 2;
			while (i < text.length && !(text[i] === '*' && text[i + 1] === '/')) {
				i++;
			}
			i++;
		} else {
			out += c;
		}
	}
	return out.replace(/,(\s*[}\]])/g, '$1');
}

// `#rgb`, `#rrggbb` or `#rrggbbaa` as hue, saturation and lightness; the alpha is dropped.
export function parseHex(colour: string | undefined): Hsl | undefined {
	const match = /^#([0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i.exec((colour ?? '').trim());
	if (!match) {
		return undefined;
	}
	let digits = match[1];
	if (digits.length <= 4) {
		digits = [...digits].map((d) => d + d).join('');
	}
	const [r, g, b] = [0, 2, 4].map((at) => parseInt(digits.slice(at, at + 2), 16) / 255);
	const max = Math.max(r, g, b);
	const min = Math.min(r, g, b);
	const lightness = (max + min) / 2;
	if (max === min) {
		return { hue: 0, saturation: 0, lightness };
	}
	const delta = max - min;
	const saturation = delta / (1 - Math.abs(2 * lightness - 1));
	let hue: number;
	if (max === r) {
		hue = ((g - b) / delta) % 6;
	} else if (max === g) {
		hue = (b - r) / delta + 2;
	} else {
		hue = (r - g) / delta + 4;
	}
	return { hue: (hue * 60 + 360) % 360, saturation, lightness };
}
