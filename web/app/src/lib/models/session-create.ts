import type { EnvironmentRevisionReference, ImageInfo, ProvisionRequest } from '@capsem/sdk';

export function selectedSessionImage(images: ImageInfo[], name: string): ImageInfo | null {
  if (!name) return null;
  const image = images.find(image => image.name === name);
  if (!image) throw new Error('The selected image is no longer available. Refresh the catalog or choose another image.');
  if (!image.image) throw new Error('This image is incompatible with the host architecture or runtime');
  return image;
}

export function sessionCreateRequest(name: string, ramMb: number | null, cpus: number | null, image: ImageInfo | null,
  environment?: EnvironmentRevisionReference, followImageUpdates = false): ProvisionRequest {
  const trimmedName = name.trim();
  if (!trimmedName) throw new Error('Name is required');
  if (image && !image.image) throw new Error('This image is incompatible with the host architecture or runtime');
  if (image && environment) throw new Error('Choose either a saved environment or an image');
  return {
    name: trimmedName, persistent: true,
    // Without a size the service applies the user's settings.
    ...(ramMb === null ? {} : { ram_mb: ramMb }), ...(cpus === null ? {} : { cpus }),
    ...(environment ? { environment, ...(followImageUpdates ? { follow_image_updates: true } : {}) } : {}),
    ...(image ? { container: { image: image.image!, args: [], env: {}, attach: false } } : {}),
  };
}
