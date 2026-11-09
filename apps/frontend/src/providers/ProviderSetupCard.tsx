import { useState } from 'react';

interface Props {
  name: string;
  actions: { label: string; onClick: () => void }[];
  onSaveKey: (key: string) => void;
  placeholder: string;
}

/** One provider: browser sign-in and an API key in one place. */
export function ProviderSetupCard({ name, actions, onSaveKey, placeholder }: Props) {
  const [key, setKey] = useState('');
  return (
    <div className="card provider-card">
      <h3>{name}</h3>
      <div className="row">
        {actions.map((a) => (
          <button key={a.label} onClick={a.onClick}>
            {a.label}
          </button>
        ))}
      </div>
      <div className="inline-form">
        <input type="password" value={key} placeholder={placeholder} aria-label={`${name} API key`} onChange={(e) => setKey(e.target.value)} />
        <button
          disabled={!key.trim()}
          onClick={() => {
            onSaveKey(key.trim());
            setKey('');
          }}
        >
          Save key
        </button>
      </div>
    </div>
  );
}
