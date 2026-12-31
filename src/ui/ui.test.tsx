import { expect, open, test } from "nsh/test";

test("Button press updates count and disabled button rejects press", async () => {
	const app = await open("./ui.fixture.tsx");
	expect(app.texts()).toContain("Press count: 0");
	await app.press("role:button[Isolate vocals]");
	expect(app.texts()).toContain("Press count: 1");
	await expect(app.press("role:button[Disabled]")).rejects.toMatchObject({
		code: "ERR_NSH_TEST_DISABLED",
	});
});

test("Checkbox and Switch toggle their controlled state", async () => {
	const app = await open("./ui.fixture.tsx");
	expect(app.texts()).toContain("Selected: vocal · Switch: off · Check: yes");
	await app.press("label:Cancel every source");
	expect(app.texts()).toContain("Selected: vocal · Switch: on · Check: yes");
	await app.press("label:Process clip");
	expect(app.texts()).toContain("Selected: vocal · Switch: on · Check: no");
});

test("Tabs and SegmentedControl switch selection", async () => {
	const app = await open("./ui.fixture.tsx");
	expect(app.texts()).toContain("Active tab: timeline");
	await app.press("text:Sources");
	expect(app.texts()).toContain("Active tab: sources");

	expect(app.texts()).toContain("Active segment: vocal");
	await app.press("text:Backing");
	expect(app.texts()).toContain("Active segment: backing");
});

test("Select opens and updates chosen value", async () => {
	const app = await open("./ui.fixture.tsx");
	await app.press("label:Export track");
	await app.press("text:Backing track only");
	expect(app.texts()).toContain("Selected: backing · Switch: off · Check: yes");
});

test("Dialog opens and closes cleanly", async () => {
	const app = await open("./ui.fixture.tsx");
	await app.press("role:button[Open dialog]");
	expect(app.texts()).toContain("Dialog body content");
	await app.press("role:button[Close]");
	expect(app.texts()).not.toContain("Dialog body content");
});

test("Sheet opens and closes cleanly", async () => {
	const app = await open("./ui.fixture.tsx");
	expect(app.texts()).not.toContain("Sheet body content");
	await app.press("role:button[Open sheet]");
	expect(app.texts()).toContain("Sheet body content");
	await app.press("label:Close");
	expect(app.texts()).not.toContain("Sheet body content");
});

test("Toast displays notification when triggered", async () => {
	const app = await open("./ui.fixture.tsx");
	await app.press("role:button[Show toast]");
	await app.waitFor("text:Export complete");
	expect(app.texts()).toContain("Export complete");
});

test("Popover opens and shows anchored content", async () => {
	const app = await open("./ui.fixture.tsx");
	await app.press("role:button[Open popover]");
	expect(app.texts()).toContain("Popover content");
});

test("Menu opens and invokes selected MenuItem", async () => {
	const app = await open("./ui.fixture.tsx");
	expect(app.texts()).toContain("Menu action: none · Palette: none");
	await app.press("role:button[Open menu]");
	await app.press("text:Reveal in folder");
	expect(app.texts()).toContain("Menu action: reveal · Palette: none");
});

test("CommandPalette opens, filters items, and invokes selection", async () => {
	const app = await open("./ui.fixture.tsx");
	expect(app.shows("id:gallery-command-palette")).toBe(false);
	await app.press("role:button[Open palette]");
	expect(app.shows("id:gallery-command-palette")).toBe(true);
	expect(app.texts()).toContain("Run vocal isolation");
	await app.press("text:Switch color theme");
	expect(app.texts()).toContain("Menu action: none · Palette: theme");
	expect(app.shows("id:gallery-command-palette")).toBe(false);
});

test("SplitPaneGroup renders resizable panels side by side", async () => {
	const app = await open("./ui.fixture.tsx");
	expect(app.shows("id:gallery-split-group")).toBe(true);
	expect(app.texts()).toContain("Left pane");
	expect(app.texts()).toContain("Right pane");
});
