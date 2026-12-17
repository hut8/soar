<script lang="ts">
	import { onMount, getContext } from 'svelte';
	import { page } from '$app/state';
	import { toStore } from 'svelte/store';
	import { MapPin, Plane, Navigation, UserCheck, ExternalLink, Pencil, X } from '@lucide/svelte';
	import { Progress } from '@skeletonlabs/skeleton-svelte';
	import { serverCall, ServerError } from '$lib/api/client';
	import { authApi } from '$lib/api/auth';
	import { auth } from '$lib/stores/auth';
	import AircraftTile from '$lib/components/AircraftTile.svelte';
	import AirportSelector from '$lib/components/AirportSelector.svelte';
	import { getLogger } from '$lib/logging';
	import { toaster } from '$lib/toaster';
	import type {
		ClubWithSoaring,
		Aircraft,
		Airport,
		ClubJoinRequestView,
		DataResponse,
		DataListResponse
	} from '$lib/types';
	import type { Writable } from 'svelte/store';

	const logger = getLogger(['soar', 'ClubDetailsPage']);

	interface LayoutData {
		club: ClubWithSoaring | null;
		loading: boolean;
		error: string;
	}

	const clubStore = getContext<Writable<LayoutData>>('clubLayout');

	let aircraft: Aircraft[] = [];
	let airport: Airport | null = null;
	let loadingAircraft = false;
	let loadingAirport = false;
	let aircraftError = '';
	let airportError = '';
	let cancellingRequest = false;
	let pendingJoinRequest: ClubJoinRequestView | null = null;
	let requestingToJoin = false;

	// `$:` doesn't track $app/state, so bridge it through a store
	const clubIdStore = toStore(() => page.params.id || '');
	$: clubId = $clubIdStore;
	$: isCurrentClub = $auth.user?.clubId === clubId;
	$: club = $clubStore.club;
	$: isClubAdmin =
		$auth.isAuthenticated &&
		(($auth.user?.clubId === clubId && $auth.user?.isClubAdmin) || $auth.user?.isAdmin);

	// Editing state
	let editing = false;
	let editName = '';
	let editIsSoaring = true;
	let editAirportSelectorValue: string[] = [];
	let editAirportId: number | null = null;
	let editStreet1 = '';
	let editStreet2 = '';
	let editCity = '';
	let editState = '';
	let editZipCode = '';
	let editCountryCode = '';
	let saving = false;
	let editError = '';

	function startEditing() {
		if (!club) return;
		editName = club.name;
		editIsSoaring = club.isSoaring ?? true;
		editAirportId = club.homeBaseAirportId ?? null;
		editAirportSelectorValue = editAirportId ? [String(editAirportId)] : [];
		editStreet1 = club.location?.street1 ?? '';
		editStreet2 = club.location?.street2 ?? '';
		editCity = club.location?.city ?? '';
		editState = club.location?.state ?? '';
		editZipCode = club.location?.zipCode ?? '';
		editCountryCode = club.location?.countryCode ?? '';
		editError = '';
		editing = true;
	}

	function cancelEditing() {
		editing = false;
		editError = '';
	}

	function handleAirportSelect(selectedAirport: Airport | null) {
		editAirportId = selectedAirport ? selectedAirport.id : null;
	}

	async function saveClub() {
		if (!club) return;

		const trimmedName = editName.trim();
		if (!trimmedName) {
			editError = 'Club name is required.';
			return;
		}

		saving = true;
		editError = '';

		try {
			const body: Record<string, unknown> = {};
			if (trimmedName !== club.name) body.name = trimmedName;
			if (editAirportId !== (club.homeBaseAirportId ?? null))
				body.homeBaseAirportId = editAirportId;
			if (editIsSoaring !== (club.isSoaring ?? true)) body.isSoaring = editIsSoaring;

			// Include address fields if any changed
			const addr = club.location;
			if (editStreet1 !== (addr?.street1 ?? '')) body.street1 = editStreet1 || null;
			if (editStreet2 !== (addr?.street2 ?? '')) body.street2 = editStreet2 || null;
			if (editCity !== (addr?.city ?? '')) body.city = editCity || null;
			if (editState !== (addr?.state ?? '')) body.state = editState || null;
			if (editZipCode !== (addr?.zipCode ?? '')) body.zipCode = editZipCode || null;
			if (editCountryCode !== (addr?.countryCode ?? '')) body.countryCode = editCountryCode || null;

			if (Object.keys(body).length === 0) {
				editing = false;
				return;
			}

			const response = await serverCall<DataResponse<ClubWithSoaring>>(`/clubs/${club.id}`, {
				method: 'PUT',
				body: JSON.stringify(body)
			});

			// Update the club store so layout header also updates
			clubStore.update((s) => ({ ...s, club: response.data }));
			editing = false;
			toaster.success({ title: 'Club updated' });

			// Reload airport if it changed
			if (response.data.homeBaseAirportId) {
				loadAirport(response.data.homeBaseAirportId);
			} else {
				airport = null;
			}
		} catch (err) {
			editError = err instanceof Error ? err.message : 'Failed to update club';
		} finally {
			saving = false;
		}
	}

	// Generate JSON-LD structured data for SEO (reactive to club changes)
	$: jsonLdScript = (() => {
		const data = {
			'@context': 'https://schema.org',
			'@type': 'SportsClub',
			name: club?.name || 'Soaring Club',
			description: club
				? `${club.name} is a soaring club${club.homeBaseAirportIdent ? ` based at ${club.homeBaseAirportIdent}` : ''}.`
				: 'View soaring club details including aircraft fleet, home base, and membership information.',
			url: `https://glider.flights/clubs/${clubId}`,
			sport: 'Gliding',
			...(club?.homeBaseAirportIdent && {
				location: { '@type': 'Place', name: club.homeBaseAirportIdent }
			})
		};
		return '<script type="application/ld+json">' + JSON.stringify(data) + '</' + 'script>';
	})();

	onMount(async () => {
		if (clubId) {
			await loadAircraft();
			if ($auth.isAuthenticated && !isCurrentClub) {
				await loadMyJoinRequest();
			}
		}
	});

	$: if (club?.homeBaseAirportId) {
		loadAirport(club.homeBaseAirportId);
	}

	async function loadAircraft() {
		if (!clubId) return;

		loadingAircraft = true;
		aircraftError = '';

		try {
			const response = await serverCall<DataListResponse<Aircraft>>(`/clubs/${clubId}/aircraft`);
			// Deduplicate by id to prevent Svelte each_key_duplicate errors
			const byId: Record<string, Aircraft> = {};
			for (const a of response.data || []) {
				if (a.id && !(a.id in byId)) byId[a.id] = a;
			}
			aircraft = Object.values(byId);
		} catch (err) {
			const errorMessage = err instanceof Error ? err.message : 'Unknown error';
			aircraftError = `Failed to load aircraft: ${errorMessage}`;
			logger.error('Error loading aircraft: {error}', { error: err });
		} finally {
			loadingAircraft = false;
		}
	}

	async function loadAirport(airportId: number) {
		loadingAirport = true;
		airportError = '';

		try {
			const response = await serverCall<DataResponse<Airport>>(`/airports/${airportId}`);
			airport = response.data;
		} catch (err) {
			const errorMessage = err instanceof Error ? err.message : 'Unknown error';
			airportError = `Failed to load airport: ${errorMessage}`;
			logger.error('Error loading airport: {error}', { error: err });
		} finally {
			loadingAirport = false;
		}
	}

	async function loadMyJoinRequest() {
		if (!$auth.isAuthenticated || !clubId) return;
		try {
			const request = await serverCall<ClubJoinRequestView>(`/clubs/${clubId}/join-requests/my`);
			pendingJoinRequest = request;
		} catch (err) {
			// 404 means no pending request - that's expected
			if (err instanceof ServerError && err.status === 404) {
				pendingJoinRequest = null;
				return;
			}
			logger.error('Error loading join request status: {error}', { error: err });
			pendingJoinRequest = null;
		}
	}

	async function requestToJoin() {
		if (!$auth.isAuthenticated || !club) return;

		requestingToJoin = true;
		try {
			const request = await serverCall<ClubJoinRequestView>(`/clubs/${club.id}/join-requests`, {
				method: 'POST',
				body: JSON.stringify({ message: null })
			});

			if (request.status === 'approved') {
				// Auto-approved (first member of empty club) — refresh user data
				await refreshCurrentUser();
				toaster.success({ title: `Welcome to ${club.name}! You are now a club admin.` });
			} else {
				pendingJoinRequest = request;
				toaster.success({ title: `Join request sent to ${club.name}` });
			}
		} catch (err) {
			const errorMessage = err instanceof Error ? err.message : 'Unknown error';
			logger.error('Error requesting to join club: {error}', { error: err });
			toaster.error({ title: 'Failed to send join request', description: errorMessage });
		} finally {
			requestingToJoin = false;
		}
	}

	async function refreshCurrentUser() {
		if (!$auth.token) return;
		try {
			const user = await authApi.getCurrentUser($auth.token);
			auth.updateUser(user);
		} catch (err) {
			logger.error('Error refreshing user data: {error}', { error: err });
		}
	}

	async function cancelJoinRequest() {
		if (!pendingJoinRequest || !club) return;

		cancellingRequest = true;
		try {
			await serverCall(`/clubs/${club.id}/join-requests/${pendingJoinRequest.id}`, {
				method: 'DELETE'
			});
			pendingJoinRequest = null;
			toaster.success({ title: 'Join request cancelled' });
		} catch (err) {
			const errorMessage = err instanceof Error ? err.message : 'Unknown error';
			logger.error('Error cancelling join request: {error}', { error: err });
			toaster.error({ title: 'Failed to cancel request', description: errorMessage });
		} finally {
			cancellingRequest = false;
		}
	}
</script>

<svelte:head>
	<title>{club?.name || 'Club Details'} - Soaring Clubs - SOAR</title>
	<meta
		name="description"
		content={club
			? `${club.name} soaring club${club.homeBaseAirportIdent ? ` based at ${club.homeBaseAirportIdent}` : ''}. View fleet, members, and club information.`
			: 'View soaring club details including aircraft fleet, home base airport, and membership information on SOAR.'}
	/>
	<link rel="canonical" href="https://glider.flights/clubs/{clubId}" />

	<!-- JSON-LD structured data for SEO -->
	<!-- eslint-disable-next-line svelte/no-at-html-tags -->
	{@html jsonLdScript}
</svelte:head>

{#if club}
	<div class="space-y-6">
		<!-- Edit Club (club admin / system admin) -->
		{#if isClubAdmin && !editing}
			<div class="flex justify-end">
				<button class="preset-tonal-surface-500 btn btn-sm" onclick={startEditing}>
					<Pencil class="mr-1 h-4 w-4" />
					Edit Club
				</button>
			</div>
		{/if}

		{#if editing && club}
			<div class="space-y-4 card p-6">
				<div class="flex items-center justify-between">
					<h2 class="h2">Edit Club</h2>
					<button
						class="btn preset-tonal btn-sm"
						onclick={cancelEditing}
						aria-label="Cancel editing"
					>
						<X class="h-4 w-4" />
					</button>
				</div>

				{#if editError}
					<div
						class="rounded border border-red-200 bg-red-50 p-3 text-sm text-red-600 dark:border-red-800 dark:bg-red-950 dark:text-red-400"
					>
						{editError}
					</div>
				{/if}

				<label class="label">
					<span class="font-semibold">Club Name</span>
					<input bind:value={editName} class="input" type="text" disabled={saving} required />
				</label>

				<label class="flex items-center gap-3">
					<input type="checkbox" bind:checked={editIsSoaring} class="checkbox" disabled={saving} />
					<span>Soaring/Gliding Club</span>
				</label>

				<div>
					<span class="label mb-1 block font-semibold">Home Base Airport</span>
					<AirportSelector
						bind:value={editAirportSelectorValue}
						onSelect={handleAirportSelect}
						placeholder="Search airports..."
						disabled={saving}
						initialAirportId={club.homeBaseAirportId ?? undefined}
					/>
				</div>

				<fieldset
					class="space-y-3 rounded-lg border border-surface-300 p-4 dark:border-surface-600"
				>
					<legend class="px-2 text-sm font-semibold text-surface-600 dark:text-surface-400">
						Address
					</legend>
					<div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
						<label class="label">
							<span>Street</span>
							<input bind:value={editStreet1} class="input" type="text" disabled={saving} />
						</label>
						<label class="label">
							<span>Street 2</span>
							<input bind:value={editStreet2} class="input" type="text" disabled={saving} />
						</label>
						<label class="label">
							<span>City</span>
							<input bind:value={editCity} class="input" type="text" disabled={saving} />
						</label>
						<label class="label">
							<span>State</span>
							<input bind:value={editState} class="input" type="text" disabled={saving} />
						</label>
						<label class="label">
							<span>ZIP Code</span>
							<input bind:value={editZipCode} class="input" type="text" disabled={saving} />
						</label>
						<label class="label">
							<span>Country</span>
							<input
								bind:value={editCountryCode}
								class="input"
								type="text"
								maxlength="2"
								placeholder="US"
								disabled={saving}
							/>
						</label>
					</div>
				</fieldset>

				<div class="flex gap-2">
					<button
						class="btn preset-filled-primary-500"
						onclick={saveClub}
						disabled={saving || !editName.trim()}
					>
						{#if saving}
							<Progress class="mr-1 h-4 w-4" />
							Saving...
						{:else}
							Save Changes
						{/if}
					</button>
					<button class="btn preset-tonal" onclick={cancelEditing} disabled={saving}>
						Cancel
					</button>
				</div>
			</div>
		{/if}

		<!-- Join / Pending request actions (for non-members) -->
		{#if $auth.isAuthenticated && !isCurrentClub}
			<div class="flex-shrink-0">
				{#if pendingJoinRequest}
					<div class="flex items-center gap-3">
						<div
							class="inline-flex items-center gap-2 rounded-full bg-warning-500 px-4 py-2 text-sm text-white"
						>
							<UserCheck class="h-4 w-4" />
							Request Pending
						</div>
						<button
							class="btn preset-tonal btn-sm"
							onclick={cancelJoinRequest}
							disabled={cancellingRequest}
						>
							{cancellingRequest ? 'Cancelling...' : 'Cancel Request'}
						</button>
					</div>
				{:else}
					<button
						class="btn preset-filled-primary-500"
						onclick={requestToJoin}
						disabled={requestingToJoin}
					>
						{#if requestingToJoin}
							<Progress class="h-4 w-4" />
						{:else}
							<UserCheck class="mr-2 h-4 w-4" />
						{/if}
						{requestingToJoin ? 'Sending...' : 'Request to Join'}
					</button>
				{/if}
			</div>
		{/if}

		<!-- Home Base Airport Section -->
		{#if club.homeBaseAirportId}
			<div class="space-y-4 card p-6">
				<h2 class="flex items-center gap-2 h2">
					<MapPin class="h-6 w-6" />
					Location
				</h2>

				<div class="flex items-start gap-3">
					<Plane class="mt-1 h-4 w-4 text-surface-500" />
					<div class="flex-1">
						<p class="text-surface-600-300-token mb-2 text-sm">Home Base Airport</p>
						{#if loadingAirport}
							<div class="flex items-center gap-2">
								<Progress class="h-4 w-4" />
								<span class="text-sm">Loading airport...</span>
							</div>
						{:else if airportError}
							<div class="text-sm text-error-500">
								{airportError}
							</div>
						{:else if airport}
							<div class="space-y-2">
								<div>
									<p class="font-semibold">{airport.name} ({airport.ident})</p>
									{#if airport.municipality}
										<p class="text-surface-600-300-token text-sm">
											{airport.municipality}{airport.isoRegion ? `, ${airport.isoRegion}` : ''}
										</p>
									{/if}
								</div>

								{#if airport.elevationFt}
									<p class="text-sm">
										<span class="text-surface-600-300-token">Elevation:</span>
										{airport.elevationFt} ft
									</p>
								{/if}

								{#if airport.runways.length > 0}
									<div>
										<p class="text-surface-600-300-token mb-1 text-sm">Runways:</p>
										<div class="space-y-1">
											{#each airport.runways as runway (runway.id)}
												<div class="bg-surface-50-900-token rounded p-2 text-sm">
													<div class="flex items-center justify-between">
														<span class="font-medium">
															{runway.low.ident || 'N/A'}/{runway.high.ident || 'N/A'}
														</span>
														{#if runway.lengthFt}
															<span class="text-surface-600-300-token">
																{runway.lengthFt}' × {runway.widthFt || 0}'
															</span>
														{/if}
													</div>
													{#if runway.surface}
														<p class="text-surface-600-300-token text-xs">
															{runway.surface}{runway.lighted ? ' • Lighted' : ''}{runway.closed
																? ' • Closed'
																: ''}
														</p>
													{/if}
												</div>
											{/each}
										</div>
									</div>
								{/if}
							</div>
						{:else}
							<p class="text-surface-600-300-token text-sm">
								Airport ID: {club.homeBaseAirportId}
							</p>
						{/if}
					</div>
				</div>
			</div>
		{/if}

		<!-- Club Aircraft Section -->
		<div class="space-y-4 card p-6">
			<h2 class="flex items-center gap-2 h2">
				<Plane class="h-6 w-6" />
				Club Aircraft
			</h2>

			{#if loadingAircraft}
				<div class="flex items-center justify-center space-x-4 py-8">
					<Progress class="h-6 w-6" />
					<span>Loading aircraft...</span>
				</div>
			{:else if aircraftError}
				<div class="alert preset-filled-error-500">
					<div class="alert-message">
						<p>{aircraftError}</p>
						<div class="alert-actions">
							<button class="btn preset-filled" onclick={loadAircraft}> Try Again </button>
						</div>
					</div>
				</div>
			{:else if aircraft.length === 0}
				<div class="text-surface-600-300-token py-8 text-center">
					<Plane class="mx-auto mb-4 h-12 w-12 text-surface-500" />
					<p>No aircraft registered to this club</p>
				</div>
			{:else}
				<div class="grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
					{#each aircraft as plane (plane.id)}
						<AircraftTile aircraft={plane} />
					{/each}
				</div>
			{/if}
		</div>

		<!-- Map Section - Shows home base airport if available -->
		{#if airport && airport.latitudeDeg && airport.longitudeDeg}
			<div class="card p-6">
				<h2 class="mb-4 flex items-center gap-2 h2">
					<Navigation class="h-6 w-6" />
					Airport Location Map
				</h2>
				<div class="border-surface-300-600-token overflow-hidden rounded-lg border">
					<!-- Embedded Google Map -->
					<iframe
						src={`https://maps.google.com/maps?q=${airport.latitudeDeg},${airport.longitudeDeg}&output=embed`}
						width="100%"
						height="500"
						style="border:0;"
						allowfullscreen
						loading="lazy"
						referrerpolicy="no-referrer-when-downgrade"
						title="Airport location map for {airport.name}"
					></iframe>
				</div>
				<div class="mt-3 flex flex-wrap gap-2">
					<a
						href={`https://www.google.com/maps/search/?api=1&query=${airport.latitudeDeg},${airport.longitudeDeg}`}
						target="_blank"
						rel="noopener noreferrer"
						class="preset-tonal-primary-500 btn btn-sm"
					>
						<ExternalLink class="mr-2 h-4 w-4" />
						View Larger Map
					</a>
					<a
						href={`https://www.google.com/maps/dir/?api=1&destination=${airport.latitudeDeg},${airport.longitudeDeg}`}
						target="_blank"
						rel="noopener noreferrer"
						class="preset-tonal-secondary-500 btn btn-sm"
					>
						<Navigation class="mr-2 h-4 w-4" />
						Get Directions
					</a>
				</div>
			</div>
		{/if}
	</div>
{/if}
