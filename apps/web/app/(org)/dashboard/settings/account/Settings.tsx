"use client";

import {
	Button,
	Input,
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectTrigger,
	SelectValue,
} from "@cap/ui";
import { type ImageUpload, Organisation } from "@cap/web-domain";
import { useMutation } from "@tanstack/react-query";
import { Effect, Option } from "effect";
import { useRouter } from "next/navigation";
import { useEffect, useId, useState } from "react";
import { toast } from "sonner";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { useDashboardContext } from "../../Contexts";
import {
	SettingsCard,
	SettingsRow,
	SettingsSection,
	StatusChip,
} from "../organization/_components/settings-ui";
import { ChangeEmail } from "./components/ChangeEmail";
import { ProfileImage } from "./components/ProfileImage";
import { patchAccountSettings } from "./server";

export const Settings = ({
	canUsePasskey = false,
	emailManaged = false,
}: {
	canUsePasskey?: boolean;
	emailManaged?: boolean;
}) => {
	const router = useRouter();
	const { organizationData, user } = useDashboardContext();
	const [firstName, setFirstName] = useState(user?.name || "");
	const [lastName, setLastName] = useState(user?.lastName || "");
	const [defaultOrgId, setDefaultOrgId] = useState<
		Organisation.OrganisationId | undefined
	>(user?.defaultOrgId || undefined);
	const [firstNameTouched, setFirstNameTouched] = useState(false);
	const nameLabelId = useId();
	const nameDescriptionId = useId();
	const firstNameErrorId = useId();
	const firstNameId = useId();
	const lastNameId = useId();
	const defaultOrgLabelId = useId();
	const defaultOrgDescriptionId = useId();
	const initialProfileImage = user?.imageUrl ?? null;
	const [profileImageOverride, setProfileImageOverride] = useState<
		ImageUpload.ImageUrl | null | undefined
	>(undefined);
	const profileImagePreviewUrl =
		profileImageOverride !== undefined
			? profileImageOverride
			: initialProfileImage;

	useEffect(() => {
		if (
			profileImageOverride !== undefined &&
			profileImageOverride === initialProfileImage
		) {
			setProfileImageOverride(undefined);
		}
	}, [initialProfileImage, profileImageOverride]);

	const firstNameMissing = !firstName.trim();
	const showFirstNameError = firstNameTouched && firstNameMissing;
	// A missing saved default and an untouched picker are the same state, so
	// null and undefined compare equal here.
	const hasChanges =
		firstName.trim() !== (user?.name ?? "").trim() ||
		lastName.trim() !== (user?.lastName ?? "").trim() ||
		(defaultOrgId ?? null) !== (user?.defaultOrgId ?? null);

	const { mutate: updateName, isPending: updateNamePending } = useMutation({
		mutationFn: async () => {
			await patchAccountSettings(
				firstName.trim(),
				lastName.trim(),
				defaultOrgId,
			);
		},
		onSuccess: () => {
			toast.success("Profile saved");
			router.refresh();
		},
		onError: () => {
			toast.error("Couldn't save your profile. Try again.");
		},
	});

	// Prevent navigation when there are unsaved changes
	useEffect(() => {
		const handleBeforeUnload = (e: BeforeUnloadEvent) => {
			if (hasChanges) {
				e.preventDefault();
				e.returnValue = "";
			}
		};

		window.addEventListener("beforeunload", handleBeforeUnload);
		return () => window.removeEventListener("beforeunload", handleBeforeUnload);
	}, [hasChanges]);

	const rpc = useRpcClient();

	const uploadProfileImageMutation = useEffectMutation({
		mutationFn: Effect.fn(function* (file: File) {
			const arrayBuffer = yield* Effect.promise(() => file.arrayBuffer());
			yield* rpc.UserUpdate({
				id: user.id,
				image: Option.some({
					data: new Uint8Array(arrayBuffer),
					contentType: file.type,
					fileName: file.name,
				}),
			});
		}),
		onSuccess: () => {
			setProfileImageOverride(undefined);
			toast.success("Profile image updated");
			router.refresh();
		},
		onError: (error) => {
			console.error("Error uploading profile image:", error);
			setProfileImageOverride(undefined);
			toast.error(
				error instanceof Error
					? error.message
					: "Couldn't upload the image. Try again.",
			);
		},
	});

	const removeProfileImageMutation = useEffectMutation({
		mutationFn: () => rpc.UserUpdate({ id: user.id, image: Option.none() }),
		onSuccess: () => {
			setProfileImageOverride(null);
			toast.success("Profile image removed");
			router.refresh();
		},
		onError: (error) => {
			console.error("Error removing profile image:", error);
			setProfileImageOverride(initialProfileImage);
			toast.error(
				error instanceof Error
					? error.message
					: "Couldn't remove the image. Try again.",
			);
		},
	});

	const isProfileImageMutating =
		uploadProfileImageMutation.isPending ||
		removeProfileImageMutation.isPending;

	const handleProfileImageChange = (file: File | null) => {
		if (!file || isProfileImageMutating) {
			return;
		}
		uploadProfileImageMutation.mutate(file);
	};

	const handleProfileImageRemove = () => {
		if (isProfileImageMutating) {
			return;
		}
		setProfileImageOverride(null);
		removeProfileImageMutation.mutate();
	};

	return (
		<>
			<form
				onSubmit={(e) => {
					e.preventDefault();
					if (firstNameMissing) {
						setFirstNameTouched(true);
						return;
					}
					updateName();
				}}
			>
				<SettingsSection title="Profile">
					<SettingsCard>
						<SettingsRow
							title="Profile image"
							description="Shows next to your comments and on caps you share. PNG, JPG or SVG, up to 1 MB."
							control={
								<ProfileImage
									initialPreviewUrl={profileImagePreviewUrl}
									onChange={handleProfileImageChange}
									onRemove={handleProfileImageRemove}
									disabled={isProfileImageMutating}
									isUploading={uploadProfileImageMutation.isPending}
									isRemoving={removeProfileImageMutation.isPending}
									userName={user?.name}
								/>
							}
						/>
						<SettingsRow
							title={<span id={nameLabelId}>Your name</span>}
							description={
								<span id={nameDescriptionId}>
									Shown on caps you share and on your profile.
								</span>
							}
							control={
								<div className="flex flex-col gap-1.5 w-full sm:w-auto">
									<fieldset
										aria-labelledby={nameLabelId}
										aria-describedby={nameDescriptionId}
										className="min-w-0 flex gap-2 w-full"
									>
										<Input
											type="text"
											placeholder="First name"
											aria-label="First name"
											aria-invalid={showFirstNameError || undefined}
											aria-describedby={
												showFirstNameError ? firstNameErrorId : undefined
											}
											autoComplete="given-name"
											className="w-full sm:w-36"
											onChange={(e) => {
												setFirstName(e.target.value);
												if (!e.target.value.trim()) setFirstNameTouched(true);
											}}
											onBlur={() => setFirstNameTouched(true)}
											defaultValue={firstName}
											id={firstNameId}
											name="firstName"
										/>
										<Input
											type="text"
											placeholder="Last name"
											aria-label="Last name"
											autoComplete="family-name"
											className="w-full sm:w-36"
											onChange={(e) => setLastName(e.target.value)}
											defaultValue={lastName}
											id={lastNameId}
											name="lastName"
										/>
									</fieldset>
									{showFirstNameError && (
										<p
											id={firstNameErrorId}
											className="text-caption text-app-danger-text"
										>
											Add a first name
										</p>
									)}
								</div>
							}
						/>
						<SettingsRow
							title="Email address"
							description={
								emailManaged
									? undefined
									: "The address you sign in to Cap with."
							}
							control={
								<div className="flex flex-wrap gap-x-3 gap-y-2 items-center w-full min-w-0 sm:w-auto">
									<p className="min-w-0 break-all text-body text-fg-1">
										{user?.email}
									</p>
									{emailManaged ? (
										<StatusChip>Managed by your organization</StatusChip>
									) : (
										user?.email && (
											<ChangeEmail
												email={user.email}
												canUsePasskey={canUsePasskey}
											/>
										)
									)}
								</div>
							}
						/>
						{(organizationData?.length ?? 0) >= 2 && (
							<SettingsRow
								title={<span id={defaultOrgLabelId}>Default organization</span>}
								description={
									<span id={defaultOrgDescriptionId}>
										New desktop recordings go here unless you pick another.
									</span>
								}
								control={
									<div className="w-full sm:w-[17rem]">
										<SelectRoot
											value={
												defaultOrgId ??
												user?.defaultOrgId ??
												organizationData?.[0]?.organization.id ??
												""
											}
											onValueChange={(value) =>
												setDefaultOrgId(Organisation.OrganisationId.make(value))
											}
										>
											<SelectTrigger
												aria-labelledby={defaultOrgLabelId}
												aria-describedby={defaultOrgDescriptionId}
												className="w-full"
											>
												<SelectValue placeholder="Choose an organization" />
											</SelectTrigger>
											<SelectContent>
												{(organizationData || []).map((org) => (
													<SelectItem
														key={org.organization.id}
														value={org.organization.id}
													>
														<span className="flex gap-2 items-center min-w-0">
															<span className="flex shrink-0">
																<SignedImageUrl
																	className="size-5"
																	image={org.organization.iconUrl}
																	name={org.organization.name}
																/>
															</span>
															<span className="truncate">
																{org.organization.name}
															</span>
														</span>
													</SelectItem>
												))}
											</SelectContent>
										</SelectRoot>
									</div>
								}
							/>
						)}
						<div className="flex justify-end px-4 py-3 rounded-b-xl sm:px-5 bg-app-sunken">
							<Button
								disabled={firstNameMissing || updateNamePending || !hasChanges}
								type="submit"
								variant="primary"
								spinner={updateNamePending}
								spinnerColor="currentColor"
								spinnerBorderColor="rgba(128,128,128,0.25)"
							>
								{updateNamePending ? "Saving…" : "Save changes"}
							</Button>
						</div>
					</SettingsCard>
				</SettingsSection>
			</form>
		</>
	);
};
