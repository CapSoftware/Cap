import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "@cap/ui";
import {
	Ellipsis,
	FolderInput,
	Globe,
	Link,
	Lock,
	type LucideIcon,
	Pencil,
	Trash2,
} from "lucide-react";
import { type RefObject, useRef } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";

interface FoldersDropdownProps {
	id: string;
	/** Names the trigger and its menu for assistive tech. */
	name?: string;
	setIsRenaming: (isRenaming: boolean) => void;
	setConfirmDeleteFolderOpen: (open: boolean) => void;
	nameRef: RefObject<HTMLInputElement | null>;
	parentId?: string | null;
	public: boolean;
	onPublicToggle: () => void;
	onCopyPublicLink: () => void;
	canEdit: boolean;
	canMove: boolean;
	onMove: () => void;
}

type FolderDropdownItem = {
	label: string;
	icon: LucideIcon;
	onClick: () => void | Promise<void>;
};

export const FoldersDropdown = ({
	name,
	setIsRenaming,
	setConfirmDeleteFolderOpen,
	nameRef,
	public: isPublic,
	onPublicToggle,
	onCopyPublicLink,
	canEdit,
	canMove,
	onMove,
}: FoldersDropdownProps) => {
	const renameRequestedRef = useRef(false);

	if (!canEdit && !isPublic) return null;

	const copyLink: FolderDropdownItem[] = isPublic
		? [{ label: "Copy public link", icon: Link, onClick: onCopyPublicLink }]
		: [];
	const items: FolderDropdownItem[] = canEdit
		? [
				{
					label: "Rename",
					icon: Pencil,
					onClick: () => {
						renameRequestedRef.current = true;
						setIsRenaming(true);
						setTimeout(() => {
							nameRef.current?.focus();
							nameRef.current?.select();
						}, 0);
					},
				},
				...(canMove
					? [{ label: "Move", icon: FolderInput, onClick: onMove }]
					: []),
				{
					label: isPublic ? "Make private" : "Make public",
					icon: isPublic ? Lock : Globe,
					onClick: onPublicToggle,
				},
				...copyLink,
			]
		: copyLink;

	return (
		<DropdownMenu>
			<DropdownMenuTrigger asChild>
				<AppButton
					variant="ghost"
					square
					aria-label={name ? `Folder options for ${name}` : "Folder options"}
					onClick={(e) => {
						e.preventDefault();
						e.stopPropagation();
					}}
					onMouseEnter={(e) => e.stopPropagation()}
					onMouseLeave={(e) => e.stopPropagation()}
					className="hit text-fg-2 data-[state=open]:bg-app-press data-[state=open]:text-fg-1 max-sm:size-10"
				>
					<Icon icon={Ellipsis} size={16} />
				</AppButton>
			</DropdownMenuTrigger>
			<DropdownMenuContent
				align="end"
				onCloseAutoFocus={(event) => {
					// Radix restores focus to the trigger on close from a setTimeout(0)
					// scheduled when the menu unmounts, so it always lands after the
					// rename focus calls below. That blur makes the field's onBlur
					// exit rename mode instantly (reported as "flashes then can't
					// type"). Opt out for rename only; other items still restore focus
					// to the trigger.
					if (!renameRequestedRef.current) return;
					renameRequestedRef.current = false;
					event.preventDefault();
					// Fallback only: never take focus back off wherever the user has
					// since clicked.
					if (document.activeElement === document.body) {
						nameRef.current?.focus();
						nameRef.current?.select();
					}
				}}
			>
				{items.map((item) => (
					<DropdownMenuItem key={item.label} onClick={item.onClick}>
						<Icon icon={item.icon} size={14} className="text-fg-3" />
						{item.label}
					</DropdownMenuItem>
				))}
				{canEdit && (
					<>
						<DropdownMenuSeparator />
						<DropdownMenuItem
							variant="danger"
							onClick={() => setConfirmDeleteFolderOpen(true)}
						>
							<Icon icon={Trash2} size={14} />
							Delete
						</DropdownMenuItem>
					</>
				)}
			</DropdownMenuContent>
		</DropdownMenu>
	);
};
