export interface ReactionDefinition {
	emoji: string;
	/** Stable key for code. */
	id: string;
	/** What people see and hear. */
	label: string;
}

export const REACTIONS: readonly ReactionDefinition[] = [
	{ emoji: "😂", id: "joy", label: "Haha" },
	{ emoji: "😍", id: "love", label: "Love" },
	{ emoji: "😮", id: "wow", label: "Wow" },
	{ emoji: "🙌", id: "yay", label: "Yay" },
	{ emoji: "👍", id: "up", label: "Like" },
	{ emoji: "👎", id: "down", label: "Not for me" },
];

export interface HandleEmojiReactionParams<TUser> {
	emoji: string;
	canReact: boolean;
	user: TUser | null | undefined;
	onRequireAuth: () => void;
	onReact: (emoji: string, user: TUser) => void | Promise<void>;
}

export function handleEmojiReaction<TUser>({
	emoji,
	canReact,
	user,
	onRequireAuth,
	onReact,
}: HandleEmojiReactionParams<TUser>): void {
	if (!canReact) return;
	if (!user) {
		onRequireAuth();
		return;
	}
	void onReact(emoji, user);
}
