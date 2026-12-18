export const OPEN_MESSENGER_EVENT = "cap:open-messenger";

export function openMessenger() {
	window.dispatchEvent(new Event(OPEN_MESSENGER_EVENT));
}
