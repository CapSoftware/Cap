import { beforeEach, expect, it, vi } from "vitest";
import { canRecordAudioOnly } from "@/lib/tool-audio";

const { getVideoTracks, getFirstPacket, getNextPacket, dispose } = vi.hoisted(
	() => ({
		getVideoTracks: vi.fn(),
		getFirstPacket: vi.fn(),
		getNextPacket: vi.fn(),
		dispose: vi.fn(),
	}),
);

vi.mock("mediabunny", () => ({
	ALL_FORMATS: [],
	BlobSource: class {},
	Input: class {
		getVideoTracks = getVideoTracks;
		dispose = dispose;
	},
	EncodedPacketSink: class {
		getFirstPacket = getFirstPacket;
		getNextPacket = getNextPacket;
	},
}));

const file = new File(["test"], "clip.mp4");
const first = { sequenceNumber: 0 };

beforeEach(() => {
	vi.clearAllMocks();
	getVideoTracks.mockResolvedValue([{}]);
	getFirstPacket.mockResolvedValue(first);
	getNextPacket.mockResolvedValue(null);
});

it("keeps a single cover picture on the audio path", async () => {
	expect(await canRecordAudioOnly(file)).toBe(true);
	expect(getFirstPacket).toHaveBeenCalledWith({ metadataOnly: true });
	expect(getNextPacket).toHaveBeenCalledWith(first, { metadataOnly: true });
	expect(dispose).toHaveBeenCalledOnce();
});

it("keeps audio with or without a cover tag when there is no video track", async () => {
	getVideoTracks.mockResolvedValueOnce([]);
	expect(await canRecordAudioOnly(file)).toBe(true);
	expect(getFirstPacket).not.toHaveBeenCalled();
});

it("refuses a missing picture once a second video packet is found", async () => {
	getNextPacket.mockResolvedValueOnce({ sequenceNumber: 1 });
	expect(await canRecordAudioOnly(file)).toBe(false);
	expect(dispose).toHaveBeenCalledOnce();
});

it("checks past a cover track for a film", async () => {
	getVideoTracks.mockResolvedValueOnce([{}, {}]);
	getNextPacket.mockResolvedValueOnce(null).mockResolvedValueOnce({});
	expect(await canRecordAudioOnly(file)).toBe(false);
	expect(getNextPacket).toHaveBeenCalledTimes(2);
});

it("keeps the browser's audio path when the parser fails", async () => {
	getNextPacket.mockRejectedValueOnce(new Error("Unsupported format"));
	expect(await canRecordAudioOnly(file)).toBe(true);
	expect(dispose).toHaveBeenCalledOnce();
});
