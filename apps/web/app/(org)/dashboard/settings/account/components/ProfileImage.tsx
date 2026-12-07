"use client";

import { Button } from "@cap/ui";
import { ImageUpload } from "@cap/web-domain";
import { Camera, Trash2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { Tooltip } from "@/components/Tooltip";

interface ProfileImageProps {
	initialPreviewUrl?: ImageUpload.ImageUrl | null;
	onChange?: (file: File | null) => void;
	onRemove?: () => void;
	disabled?: boolean;
	isUploading?: boolean;
	isRemoving?: boolean;
	userName?: string | null;
}

export function ProfileImage({
	initialPreviewUrl,
	onChange,
	onRemove,
	disabled = false,
	isUploading = false,
	isRemoving = false,
	userName,
}: ProfileImageProps) {
	const [previewUrl, setPreviewUrl] = useState<ImageUpload.ImageUrl | null>(
		initialPreviewUrl || null,
	);
	const [isLocalPreview, setIsLocalPreview] = useState(false);
	const fileInputRef = useRef<HTMLInputElement>(null);

	// Reset isRemoving when the parent confirms the operation completed
	useEffect(() => {
		if (initialPreviewUrl !== undefined) {
			setPreviewUrl(initialPreviewUrl);
			setIsLocalPreview(false);
		}
	}, [initialPreviewUrl]);

	const handleFileChange = () => {
		const input = fileInputRef.current;
		const file = input?.files?.[0];
		// Clear the input so picking the same file again still fires onChange.
		if (input) input.value = "";
		if (!file) return;
		const sizeLimit = 1024 * 1024 * 1;
		if (file.size > sizeLimit) {
			toast.error("Choose an image under 1 MB.");
			return;
		}
		if (previewUrl && isLocalPreview) {
			URL.revokeObjectURL(previewUrl);
		}
		const objectUrl = URL.createObjectURL(file);
		setPreviewUrl(ImageUpload.ImageUrl.make(objectUrl));
		setIsLocalPreview(true);
		onChange?.(file);
	};

	const handleRemove = () => {
		if (previewUrl && isLocalPreview) {
			URL.revokeObjectURL(previewUrl);
		}
		setPreviewUrl(null);
		setIsLocalPreview(false);
		if (fileInputRef.current) {
			fileInputRef.current.value = "";
		}
		onRemove?.();
	};

	const handleUploadClick = () => {
		if (!disabled && !isUploading && !isRemoving) {
			fileInputRef.current?.click();
		}
	};

	const isLoading = isUploading || isRemoving;

	const pickerDisabled = disabled || isLoading;

	return (
		<div className="flex gap-3 items-center">
			<button
				type="button"
				aria-label="Change profile image"
				onClick={handleUploadClick}
				disabled={pickerDisabled}
				className="group relative rounded-full size-10 shrink-0 focus-ring disabled:cursor-not-allowed"
			>
				<span className="block overflow-hidden rounded-full size-10">
					<SignedImageUrl
						image={previewUrl}
						name={userName || "You"}
						className="size-10"
						letterClass="text-body"
					/>
				</span>
				<span
					aria-hidden="true"
					className="flex absolute inset-0 justify-center items-center text-white rounded-full opacity-0 transition-opacity duration-150 ease-snap bg-black/40 group-hover:opacity-100 group-focus-visible:opacity-100 group-disabled:opacity-0"
				>
					<Icon icon={Camera} size={16} />
				</span>
			</button>
			<input
				type="file"
				className="hidden h-0"
				accept="image/jpeg, image/jpg, image/png, image/svg+xml"
				ref={fileInputRef}
				onChange={handleFileChange}
				disabled={pickerDisabled}
			/>
			<Button
				type="button"
				variant="secondary"
				disabled={pickerDisabled}
				onClick={handleUploadClick}
				spinner={isUploading}
				spinnerColor="currentColor"
				spinnerBorderColor="rgba(128,128,128,0.25)"
			>
				{isUploading ? "Uploading…" : "Upload image"}
			</Button>
			{(previewUrl || isRemoving) && !isUploading && (
				<Tooltip content="Remove image">
					<Button
						type="button"
						variant="secondary"
						size="icon"
						disabled={pickerDisabled}
						onClick={handleRemove}
						aria-label="Remove image"
						spinnerClassName="mr-0"
						spinnerColor="currentColor"
						spinnerBorderColor="rgba(128,128,128,0.25)"
						spinner={isRemoving}
					>
						{isRemoving ? null : <Icon icon={Trash2} size={14} />}
					</Button>
				</Tooltip>
			)}
		</div>
	);
}
