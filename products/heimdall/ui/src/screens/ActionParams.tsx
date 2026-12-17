import * as React from 'react';
import { Input, Select } from '@midgard/design-system';
import { heimdallParamProblem } from '@midgard/sdk';
import type { HeimdallParam } from '@midgard/sdk';

/** Whether every declared parameter has an allowed value. */
export function paramsReady(specs: Record<string, HeimdallParam>, values: Record<string, string>): boolean {
  return Object.entries(specs).every(([name, spec]) => heimdallParamProblem(spec, values[name] ?? '') === null);
}

/** The values an action type needs, each with its limits. Nothing is filled in for the
 *  person proposing: every value is one they chose. [RF-H-4] [FR-H-5] */
export function ActionParams({ specs, values, onChange }: {
  specs: Record<string, HeimdallParam>;
  values: Record<string, string>;
  onChange: (values: Record<string, string>) => void;
}) {
  const set = (name: string, value: string) => onChange({ ...values, [name]: value });
  return (
    <>
      {Object.entries(specs).map(([name, spec]) => {
        const value = values[name] ?? '';
        if (spec.kind === 'choice') {
          return (
            <Select
              key={name}
              label={name}
              size="sm"
              fullWidth
              value={value}
              options={[{ value: '', label: 'Choose…' }, ...spec.choices]}
              onChange={(ev) => set(name, ev.target.value)}
            />
          );
        }
        const limit = spec.kind === 'number' ? `${spec.min} to ${spec.max}` : `Up to ${spec.maxLength} characters`;
        return (
          <Input
            key={name}
            label={name}
            size="sm"
            fullWidth
            mono
            value={value}
            hint={limit}
            error={value ? heimdallParamProblem(spec, value) ?? undefined : undefined}
            inputMode={spec.kind === 'number' ? 'decimal' : undefined}
            onChange={(ev) => set(name, ev.target.value)}
          />
        );
      })}
    </>
  );
}
